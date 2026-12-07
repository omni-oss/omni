//! `@omni/javascript` native handler.

mod claims;
mod lockfile;
mod manager;
mod options;
mod workspace;

use std::sync::Arc;

use async_trait::async_trait;
use omni_plugin::{
    InferProjectsHandler, InferProjectsRequest, InferProjectsResponse, LimitId,
    Notice, NoticeSeverity, OnWorkspaceHandler, OnWorkspaceRequest,
    OnWorkspaceResult, ProjectDiscoveryError, ProjectDiscoveryHandlers,
    ResolveDependenciesHandler, ResolveDependenciesRequest,
    ResolveDependenciesResponse,
};

pub(crate) fn handlers() -> ProjectDiscoveryHandlers {
    ProjectDiscoveryHandlers {
        on_workspace: Some(Arc::new(OptionsValidator)),
        infer_projects: Some(Arc::new(Infer)),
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

struct Infer;

#[async_trait]
impl InferProjectsHandler for Infer {
    async fn infer_projects(
        &self,
        ctx: &omni_plugin::InferenceContext<'_>,
        req: InferProjectsRequest,
    ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
        let options = options::parse(&req.envelope.options)?;
        let max = req
            .envelope
            .limits
            .get(LimitId::MaxNoticesPerResponse)
            .unwrap_or(64) as usize;
        let budget = max.saturating_sub(1);
        let mut used = 0usize;
        let mut truncated = 0usize;
        let mut results = Vec::with_capacity(req.roots.len());
        for root in &req.roots {
            let mut result = workspace::infer_root(ctx, root, &options).await?;
            let available = budget.saturating_sub(used);
            if result.notices.len() > available {
                truncated += result.notices.len() - available;
                result.notices.truncate(available);
            }
            used += result.notices.len();
            results.push(result);
        }
        if truncated > 0
            && max > 0
            && let Some(last) = results.last_mut()
        {
            last.notices.push(Notice {
                    code: "plugin_builtins_notices_truncated".to_owned(),
                    severity: NoticeSeverity::Warning,
                    message: format!(
                        "{truncated} discovery notices were omitted to stay within the response limit"
                    ),
                path: None,
            });
        }
        Ok(InferProjectsResponse { results })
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
