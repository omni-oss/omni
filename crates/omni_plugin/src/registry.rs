//! Typed module registration.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use omni_plugin_configurations::{
    PluginHook, PluginManifest, ProjectDiscoveryModule,
};

use crate::error::ProjectDiscoveryError;
use crate::hook::{
    FilterCandidatesRequest, FilterCandidatesResponse, InferProjectsRequest,
    InferProjectsResponse, ObserveRequest, ObserveResponse, OnWorkspaceRequest,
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
    ) -> Result<OnWorkspaceResult, ProjectDiscoveryError>;
}

#[async_trait]
pub trait FilterCandidatesHandler: Send + Sync {
    async fn filter_candidates(
        &self,
        ctx: &CandidateContext<'_>,
        req: FilterCandidatesRequest,
    ) -> Result<FilterCandidatesResponse, ProjectDiscoveryError>;
}

#[async_trait]
pub trait InferProjectsHandler: Send + Sync {
    async fn infer_projects(
        &self,
        ctx: &InferenceContext<'_>,
        req: InferProjectsRequest,
    ) -> Result<InferProjectsResponse, ProjectDiscoveryError>;
}

#[async_trait]
pub trait ResolveDependenciesHandler: Send + Sync {
    async fn resolve_dependencies(
        &self,
        ctx: &ResolutionContext<'_>,
        req: ResolveDependenciesRequest,
    ) -> Result<ResolveDependenciesResponse, ProjectDiscoveryError>;
}

#[async_trait]
pub trait ObserveHandler: Send + Sync {
    async fn observe(
        &self,
        ctx: &ObservationContext<'_>,
        req: ObserveRequest,
    ) -> Result<ObserveResponse, ProjectDiscoveryError>;
}

#[derive(Clone, Default)]
pub struct ProjectDiscoveryHandlers {
    pub on_workspace: Option<Arc<dyn OnWorkspaceHandler>>,
    pub filter_candidates: Option<Arc<dyn FilterCandidatesHandler>>,
    pub infer_projects: Option<Arc<dyn InferProjectsHandler>>,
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
            (PluginHook::InferProjects, self.infer_projects.is_some()),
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
    module: ProjectDiscoveryModule,
    handlers: ProjectDiscoveryHandlers,
}

impl RegisteredProjectDiscovery {
    pub fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }
    pub fn module(&self) -> &ProjectDiscoveryModule {
        &self.module
    }
    pub fn handlers(&self) -> &ProjectDiscoveryHandlers {
        &self.handlers
    }
}

#[derive(Default)]
pub struct ModuleRegistry {
    project_discovery: Option<RegisteredProjectDiscovery>,
}

#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error("a project discovery handler is already registered")]
    AlreadyRegistered,
    #[error("invalid plugin manifest: {0}")]
    Manifest(omni_plugin_configurations::ManifestValidationError),
    #[error("manifest has no project_discovery module")]
    MissingManifestModule,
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

impl ModuleRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_project_discovery(
        &mut self,
        manifest: PluginManifest,
        handlers: ProjectDiscoveryHandlers,
    ) -> Result<(), RegistryError> {
        self.register_project_discovery_with_runtime(
            manifest,
            handlers,
            omni_plugin_configurations::PluginRuntime::Native,
        )
    }

    /// Register a module for the expected runtime. Native builtins use
    /// `Native`; the Wasm adapter uses `Wasm`. The manifest is otherwise
    /// validated identically, including hook-set and participation rules.
    pub fn register_project_discovery_with_runtime(
        &mut self,
        manifest: PluginManifest,
        handlers: ProjectDiscoveryHandlers,
        runtime: omni_plugin_configurations::PluginRuntime,
    ) -> Result<(), RegistryError> {
        if self.project_discovery.is_some() {
            return Err(RegistryError::AlreadyRegistered);
        }
        manifest.validate().map_err(RegistryError::Manifest)?;
        if manifest.runtime != runtime {
            return Err(RegistryError::UnsupportedRuntime {
                runtime: manifest.runtime,
            });
        }
        let Some(module) = manifest.modules.project_discovery.clone() else {
            return Err(RegistryError::MissingManifestModule);
        };
        if handlers.is_empty() {
            return Err(RegistryError::EmptyHandlerSet);
        }
        semver::VersionReq::parse(&module.api).map_err(|source| {
            RegistryError::InvalidApiRange {
                value: module.api.clone(),
                source,
            }
        })?;
        let declared: HashSet<PluginHook> =
            module.hooks.iter().copied().collect();
        if declared.len() != module.hooks.len() {
            for hook in &module.hooks {
                if module.hooks.iter().filter(|h| *h == hook).count() > 1 {
                    return Err(RegistryError::DuplicateDeclaredHook(*hook));
                }
            }
        }
        let registered = handlers.hooks();
        for hook in [
            PluginHook::OnWorkspace,
            PluginHook::FilterCandidates,
            PluginHook::InferProjects,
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
            && !declared.contains(&PluginHook::InferProjects)
        {
            let valid = module.participation.as_ref().is_some_and(|p| {
                p.mode
                    == omni_plugin_configurations::ParticipationMode::ResolutionOnly
                    && p.roots.is_some()
            });
            if !valid {
                return Err(RegistryError::InvalidParticipation {
                    reason:
                        "resolve_dependencies without infer_projects requires \
                             resolution_only participation with roots"
                            .into(),
                });
            }
        }
        if let Some(participation) = &module.participation
            && participation.mode
                == omni_plugin_configurations::ParticipationMode::ResolutionOnly
            && (!declared.contains(&PluginHook::ResolveDependencies)
                || declared.contains(&PluginHook::InferProjects)
                || participation.roots.is_none())
        {
            return Err(RegistryError::InvalidParticipation {
                reason: "invalid resolution_only participation".into(),
            });
        }
        self.project_discovery = Some(RegisteredProjectDiscovery {
            manifest,
            module,
            handlers,
        });
        Ok(())
    }

    pub fn project_discovery(&self) -> Option<&RegisteredProjectDiscovery> {
        self.project_discovery.as_ref()
    }
}
