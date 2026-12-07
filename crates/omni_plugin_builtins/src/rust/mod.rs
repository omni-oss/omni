//! `@omni/rust` (Cargo) native handler.

mod claims;
mod manifest;
mod options;
mod resolve;
mod tasks;

use std::sync::Arc;

use async_trait::async_trait;
use omni_plugin::{
    InferProjectsHandler, InferProjectsRequest, InferProjectsResponse, LimitId,
    Notice, NoticeSeverity, OnWorkspaceHandler, OnWorkspaceRequest,
    OnWorkspaceResult, ProjectDiscoveryError, ProjectDiscoveryHandlers,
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
            let cargo = manifest::inspect(ctx, &root.root).await?;
            let Some(package) = &cargo.package else {
                let claims = manifest::virtual_membership_claims(
                    ctx, &root.root, &cargo,
                )
                .await?;
                results.push(omni_plugin::InferProjectsResult {
                    root: root.root.clone(),
                    outcome: omni_plugin::InferenceOutcome::Declined {},
                    state: omni_plugin::StateUpdate::Keep {},
                    claims,
                    notices: Vec::new(),
                });
                continue;
            };
            let claims = claims::build(ctx, &root.root, &cargo).await?;
            let state =
                omni_plugin::StateUpdate::Replace(omni_plugin::StateValue {
                    version: 1,
                    bytes: serde_json::to_vec(&claims.categories)
                        .expect("category state serializes"),
                });
            let contribution = omni_plugin::ProjectContribution {
                name: config_utils::Presence::Value(Some(package.name.clone())),
                tasks: {
                    let tasks = tasks::build(
                        &root.root,
                        &cargo,
                        &package.name,
                        &options,
                    )?;
                    if tasks.is_empty() {
                        config_utils::Presence::Absent
                    } else {
                        config_utils::Presence::Value(Some(tasks))
                    }
                },
                ..Default::default()
            };
            let mut notices = claims.notices;
            let available = budget.saturating_sub(used);
            if notices.len() > available {
                truncated += notices.len() - available;
                notices.truncate(available);
            }
            used += notices.len();
            results.push(omni_plugin::InferProjectsResult {
                root: root.root.clone(),
                outcome: omni_plugin::InferenceOutcome::Accepted {
                    project: Box::new(contribution),
                },
                state,
                claims: claims.claims,
                notices,
            });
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
