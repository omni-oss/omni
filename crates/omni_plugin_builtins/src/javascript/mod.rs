//! `@omni/javascript` native handler.

mod claims;
mod lockfile;
mod manager;
mod options;
mod resolve;
mod tasks;
mod workspace;

use std::sync::Arc;

use async_trait::async_trait;
use omni_plugin::{
    InferProjectsHandler, InferProjectsRequest, InferProjectsResponse,
    OnWorkspaceHandler, OnWorkspaceRequest, OnWorkspaceResult,
    ProjectDiscoveryError, ProjectDiscoveryHandlers,
};

pub(crate) fn handlers() -> ProjectDiscoveryHandlers {
    ProjectDiscoveryHandlers {
        on_workspace: Some(Arc::new(OptionsValidator)),
        infer_projects: Some(Arc::new(Infer)),
        resolve_dependencies: Some(Arc::new(resolve::Resolve)),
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

struct Infer;

#[async_trait]
impl InferProjectsHandler for Infer {
    async fn infer_projects(
        &self,
        ctx: &omni_plugin::InferenceContext<'_>,
        req: InferProjectsRequest,
    ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
        let options = options::parse(&req.envelope.options)?;
        let mut results = Vec::with_capacity(req.roots.len());
        for root in &req.roots {
            results.push(workspace::infer_root(ctx, root, &options).await?);
        }
        Ok(InferProjectsResponse { results })
    }
}
