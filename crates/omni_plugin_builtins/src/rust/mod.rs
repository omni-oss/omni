//! `@omni/rust` (Cargo) native handler.

mod options;

use std::sync::Arc;

use async_trait::async_trait;
use omni_plugin::{
    InferProjectsHandler, InferProjectsRequest, InferProjectsResponse,
    OnWorkspaceHandler, OnWorkspaceRequest, OnWorkspaceResult,
    ProjectDiscoveryError, ProjectDiscoveryHandlers,
    ResolveDependenciesHandler, ResolveDependenciesRequest,
    ResolveDependenciesResponse,
};

pub(crate) fn handlers() -> ProjectDiscoveryHandlers {
    ProjectDiscoveryHandlers {
        on_workspace: Some(Arc::new(OptionsValidator)),
        infer_projects: Some(Arc::new(Decline)),
        resolve_dependencies: Some(Arc::new(Unchanged)),
        ..ProjectDiscoveryHandlers::default()
    }
}

struct OptionsValidator;

#[async_trait]
impl OnWorkspaceHandler for OptionsValidator {
    async fn on_workspace(
        &self,
        _ctx: &omni_plugin::WorkspaceContext<'_>,
        req: OnWorkspaceRequest,
    ) -> Result<OnWorkspaceResult, ProjectDiscoveryError> {
        options::parse(&req.envelope.options)?;
        Ok(OnWorkspaceResult::unchanged())
    }
}

struct Decline;

#[async_trait]
impl InferProjectsHandler for Decline {
    async fn infer_projects(
        &self,
        _ctx: &omni_plugin::InferenceContext<'_>,
        req: InferProjectsRequest,
    ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
        Ok(InferProjectsResponse::decline_all(&req))
    }
}

struct Unchanged;

#[async_trait]
impl ResolveDependenciesHandler for Unchanged {
    async fn resolve_dependencies(
        &self,
        _ctx: &omni_plugin::ResolutionContext<'_>,
        req: ResolveDependenciesRequest,
    ) -> Result<ResolveDependenciesResponse, ProjectDiscoveryError> {
        Ok(ResolveDependenciesResponse::unchanged(&req))
    }
}
