//! `resolve-dependencies` for `@omni/rust`.

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use omni_plugin::{
    Claim, ClaimQuery, ClaimQueryRequest, ClaimScope, Cursor,
    DependencyResolution, LimitId, Notice, NoticeSeverity,
    PackageDependencySelector, Page, ProjectDiscoveryError, ProjectRootId,
    ResolutionContext, ResolveDependenciesHandler, ResolveDependenciesRequest,
    ResolveDependenciesResponse, ResolveDependenciesResult, RootRef,
    StateSnapshot,
};

use super::claims::{Category, CategoryEntry, fingerprint};
use super::options;

pub(crate) struct Resolve;

#[async_trait]
impl ResolveDependenciesHandler for Resolve {
    async fn resolve_dependencies(
        &self,
        ctx: &ResolutionContext<'_>,
        req: ResolveDependenciesRequest,
    ) -> Result<ResolveDependenciesResponse, ProjectDiscoveryError> {
        let options = options::parse(&req.envelope.options)?;
        let page = max_page(&req);
        let mut catalog: Option<BTreeSet<ProjectRootId>> = None;
        let max_notices = req
            .envelope
            .limits
            .get(LimitId::MaxNoticesPerResponse)
            .unwrap_or(64) as usize;
        let notice_budget = max_notices.saturating_sub(1);
        let mut notice_count = 0usize;
        let mut truncated = 0usize;
        let mut results = Vec::with_capacity(req.roots.len());
        for root in &req.roots {
            let mut dependencies = Vec::new();
            let mut notices = Vec::new();
            if options.infer_project_edges.unwrap_or(true) {
                if catalog.is_none() {
                    catalog = Some(selected_catalog(ctx, page.clone()).await?);
                }
                let catalog = catalog.as_ref().expect("catalog loaded");
                let categories = categories(ctx.state, root)?;
                let claims =
                    own_dependency_claims(ctx, &root.root, page.clone())
                        .await?;
                let mut seen = BTreeSet::new();
                let mut noticed = BTreeSet::new();
                for claim in claims {
                    let Claim::PackageDependency {
                        source_root,
                        dependency_name,
                        requested,
                        resolution,
                        ..
                    } = claim
                    else {
                        continue;
                    };
                    if source_root.as_str() != root.root.path().as_str() {
                        continue;
                    }
                    let DependencyResolution::Workspace { project_root } =
                        resolution
                    else {
                        continue;
                    };
                    let key = fingerprint(&dependency_name, &requested);
                    let category = categories.get(&key).ok_or_else(|| {
                        discovery_error(format!(
                            "missing private category for `{dependency_name}`"
                        ))
                    })?;
                    if *category == Category::Dev {
                        continue;
                    }
                    let target = ProjectRootId::try_from(
                        project_root.as_str().to_owned(),
                    )
                    .map_err(|error| discovery_error(error.to_string()))?;
                    if catalog.contains(&target) {
                        if seen.insert(project_root.clone()) {
                            dependencies.push(RootRef {
                                project_root: project_root.clone(),
                            });
                        }
                    } else if noticed.insert(project_root.clone()) {
                        if notice_count < notice_budget {
                            notices.push(Notice {
                                code: "plugin_builtins_partial_workspace"
                                    .to_owned(),
                                severity: NoticeSeverity::Warning,
                                message: format!(
                                    "dependency `{dependency_name}` resolves to `{}`, which is not a selected project",
                                    project_root.as_str()
                                ),
                                path: Some(root.root.path().clone()),
                            });
                            notice_count += 1;
                        } else {
                            truncated += 1;
                        }
                    }
                }
            }
            results.push(ResolveDependenciesResult {
                root: root.root.clone(),
                dependencies,
                state: omni_plugin::StateUpdate::Keep {},
                notices,
            });
        }
        if truncated > 0
            && max_notices > 0
            && let Some(last) = results.last_mut()
        {
            last.notices.push(Notice {
                code: "plugin_builtins_notices_truncated".to_owned(),
                severity: NoticeSeverity::Warning,
                message: format!(
                    "{truncated} partial-workspace notices were omitted to stay within the response limit"
                ),
                path: None,
            });
        }
        Ok(ResolveDependenciesResponse { results })
    }
}

fn categories(
    state: &StateSnapshot,
    root: &omni_plugin::ResolutionRoot,
) -> Result<BTreeMap<String, Category>, ProjectDiscoveryError> {
    let Some(value) = state.roots.get(&root.root) else {
        return Err(discovery_error(format!(
            "missing private category state for `{}`",
            root.root.as_str()
        )));
    };
    let entries: Vec<CategoryEntry> = serde_json::from_slice(&value.bytes)
        .map_err(|error| discovery_error(error.to_string()))?;
    Ok(entries
        .into_iter()
        .map(|entry| (entry.key, entry.category))
        .collect())
}

fn max_page(req: &ResolveDependenciesRequest) -> Page {
    Page {
        limit: req
            .envelope
            .limits
            .get(LimitId::MaxPageSize)
            .unwrap_or(50)
            .min(u64::from(u16::MAX)) as u16,
        cursor: None,
    }
}

async fn selected_catalog(
    ctx: &ResolutionContext<'_>,
    page: Page,
) -> Result<BTreeSet<ProjectRootId>, ProjectDiscoveryError> {
    let mut out = BTreeSet::new();
    let mut cursor: Option<Cursor> = None;
    loop {
        let response = ctx
            .catalog
            .catalog(omni_plugin::CatalogQueryRequest {
                page: Page {
                    limit: page.limit,
                    cursor,
                },
            })
            .await?;
        for root in response.items {
            out.insert(root.root);
        }
        cursor = response.next;
        if cursor.is_none() {
            break;
        }
    }
    Ok(out)
}

async fn own_dependency_claims(
    ctx: &ResolutionContext<'_>,
    root: &ProjectRootId,
    page: Page,
) -> Result<Vec<Claim>, ProjectDiscoveryError> {
    let mut out = Vec::new();
    let mut cursor: Option<Cursor> = None;
    loop {
        let response = ctx
            .claims
            .claims(ClaimQueryRequest {
                queries: vec![ClaimQuery::PackageDependency {
                    scope: ClaimScope::SelfView {},
                    filter: PackageDependencySelector {
                        source_root: Some(root.path().clone()),
                        ..Default::default()
                    },
                    page: Page {
                        limit: page.limit,
                        cursor,
                    },
                }],
            })
            .await?;
        let Some(page) = response.results.into_iter().next() else {
            return Err(discovery_error(
                "claim query returned no page".to_owned(),
            ));
        };
        out.extend(page.items.into_iter().map(|row| row.claim));
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    Ok(out)
}

fn discovery_error(message: String) -> ProjectDiscoveryError {
    ProjectDiscoveryError {
        kind: omni_plugin::ErrorKind::UnsupportedInput,
        message,
        root: None,
        path: None,
        detail: None,
        format: None,
        version: None,
    }
}
