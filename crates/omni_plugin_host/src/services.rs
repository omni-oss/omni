//! Host-side service implementations used by the scheduler.
//!
//! These are deliberately minimal: P06 wires the typed views, while P08 owns
//! the real index, tracked-input, catalog and final-project services.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use omni_plugin::{
    CatalogQueries, CatalogQueryRequest, CatalogQueryResponse, FinalProject,
    FinalProjectQueries, FinalProjectQueryRequest, FinalProjectQueryResponse,
    IndexView, ListObservation, ListRequest, ProjectDiscoveryError,
    ProjectRootId, TrackedInputs, WorkspacePath,
};

/// An index view that reports the service as unavailable.
///
/// P08 supplies the real shared index. A filter that relies on the index must
/// not silently observe an empty workspace.
pub struct EmptyIndex;

impl EmptyIndex {
    /// Stable identity of the empty index service.
    pub fn fingerprint() -> &'static str {
        "empty-index/v1"
    }
}

#[async_trait]
impl IndexView for EmptyIndex {
    async fn list(
        &self,
        request: ListRequest,
    ) -> Result<ListObservation, ProjectDiscoveryError> {
        Err(ProjectDiscoveryError {
            kind: omni_plugin::ErrorKind::InputUnavailable,
            message: "no index service is wired for this host".into(),
            root: Some(request.root),
            path: None,
            detail: None,
            format: None,
            version: None,
        })
    }
}

/// Inputs are unavailable in P06 tests; P08 supplies the contained-read service.
pub struct UnavailableInputs;

#[async_trait]
impl TrackedInputs for UnavailableInputs {
    async fn read(
        &self,
        request: omni_plugin::ReadRequest,
    ) -> Result<omni_plugin::ReadObservation, ProjectDiscoveryError> {
        Err(ProjectDiscoveryError {
            kind: omni_plugin::ErrorKind::InputUnavailable,
            message: format!("no tracked-input service for {}", request.path),
            root: Some(request.root),
            path: None,
            detail: None,
            format: None,
            version: None,
        })
    }

    async fn exists(
        &self,
        _request: omni_plugin::ExistsRequest,
    ) -> Result<bool, ProjectDiscoveryError> {
        Err(ProjectDiscoveryError {
            kind: omni_plugin::ErrorKind::InputUnavailable,
            message: "no tracked-input service".into(),
            root: None,
            path: None,
            detail: None,
            format: None,
            version: None,
        })
    }
}

/// A frozen catalog of roots for resolution/observe queries.
#[derive(Debug, Clone, Default)]
pub struct StaticCatalog {
    pub roots: Vec<omni_plugin::CatalogRoot>,
}

impl StaticCatalog {
    /// Canonical identity of the catalog the hook actually queries.
    pub fn fingerprint(&self) -> String {
        let bytes =
            serde_json::to_vec(&self.roots).expect("catalog roots serialize");
        blake3::hash(&bytes).to_hex().to_string()
    }
}

#[async_trait]
impl CatalogQueries for StaticCatalog {
    async fn catalog(
        &self,
        request: CatalogQueryRequest,
    ) -> Result<CatalogQueryResponse, ProjectDiscoveryError> {
        let limit = request.page.limit as usize;
        if limit == 0 {
            return Err(invalid_query());
        }
        let start = cursor_position(request.page.cursor.as_ref())?;
        let items = self
            .roots
            .iter()
            .skip(start)
            .take(limit)
            .cloned()
            .collect::<Vec<_>>();
        let position = start + items.len();
        let next = (position < self.roots.len()).then(|| {
            omni_plugin::Cursor::new(position.to_string().into_bytes())
        });
        Ok(CatalogQueryResponse { items, next })
    }
}

/// A frozen final-project view for observe.
#[derive(Debug, Clone, Default)]
pub struct StaticFinalProjects {
    pub projects: BTreeMap<ProjectRootId, FinalProject>,
}

#[async_trait]
impl FinalProjectQueries for StaticFinalProjects {
    async fn final_projects(
        &self,
        request: FinalProjectQueryRequest,
    ) -> Result<FinalProjectQueryResponse, ProjectDiscoveryError> {
        let mut results = Vec::new();
        for query in request.queries {
            let limit = query.page.limit as usize;
            if limit == 0 {
                return Err(invalid_query());
            }
            let start = cursor_position(query.page.cursor.as_ref())?;
            let items: Vec<FinalProject> = match &query.root {
                Some(root) => {
                    self.projects.get(root).cloned().into_iter().collect()
                }
                None => self.projects.values().cloned().collect(),
            };
            let page: Vec<FinalProject> =
                items.iter().skip(start).take(limit).cloned().collect();
            let position = start + page.len();
            let next = (position < items.len()).then(|| {
                omni_plugin::Cursor::new(position.to_string().into_bytes())
            });
            results.push(omni_plugin::FinalProjectPage { items: page, next });
        }
        Ok(FinalProjectQueryResponse { results })
    }
}

/// A catalog view narrowed to one activation's observation subjects.
pub struct NarrowedCatalog {
    pub inner: Arc<StaticCatalog>,
    pub allowed: BTreeSet<ProjectRootId>,
}

#[async_trait]
impl CatalogQueries for NarrowedCatalog {
    async fn catalog(
        &self,
        request: CatalogQueryRequest,
    ) -> Result<CatalogQueryResponse, ProjectDiscoveryError> {
        let narrowed = StaticCatalog {
            roots: self
                .inner
                .roots
                .iter()
                .filter(|root| self.allowed.contains(&root.root))
                .cloned()
                .collect(),
        };
        narrowed.catalog(request).await
    }
}

/// A final-project view narrowed to one activation's observation subjects.
pub struct NarrowedFinalProjects {
    pub inner: Arc<StaticFinalProjects>,
    pub allowed: BTreeSet<ProjectRootId>,
}

#[async_trait]
impl FinalProjectQueries for NarrowedFinalProjects {
    async fn final_projects(
        &self,
        request: FinalProjectQueryRequest,
    ) -> Result<FinalProjectQueryResponse, ProjectDiscoveryError> {
        for query in &request.queries {
            if let Some(root) = &query.root
                && !self.allowed.contains(root)
            {
                return Err(claim_access_denied(root));
            }
        }
        let narrowed = StaticFinalProjects {
            projects: self
                .inner
                .projects
                .iter()
                .filter(|(root, _)| self.allowed.contains(*root))
                .map(|(root, project)| (root.clone(), project.clone()))
                .collect(),
        };
        narrowed.final_projects(request).await
    }
}

fn claim_access_denied(root: &ProjectRootId) -> ProjectDiscoveryError {
    ProjectDiscoveryError {
        kind: omni_plugin::ErrorKind::ClaimAccessDenied,
        message: format!("root `{root}` is outside the observation view"),
        root: Some(root.clone()),
        path: None,
        detail: None,
        format: None,
        version: None,
    }
}

fn cursor_position(
    cursor: Option<&omni_plugin::Cursor>,
) -> Result<usize, ProjectDiscoveryError> {
    match cursor {
        None => Ok(0),
        Some(cursor) => std::str::from_utf8(&cursor.token)
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .ok_or_else(invalid_cursor),
    }
}

fn invalid_cursor() -> ProjectDiscoveryError {
    ProjectDiscoveryError {
        kind: omni_plugin::ErrorKind::InvalidCursor,
        message: "invalid cursor".into(),
        root: None,
        path: None,
        detail: None,
        format: None,
        version: None,
    }
}

fn invalid_query() -> ProjectDiscoveryError {
    ProjectDiscoveryError {
        kind: omni_plugin::ErrorKind::InvalidQuery,
        message: "invalid query".into(),
        root: None,
        path: None,
        detail: None,
        format: None,
        version: None,
    }
}

/// Roots a catalog row reports as approved candidates.
pub fn approved_roots(
    roots: &[omni_plugin::CatalogRoot],
) -> BTreeSet<ProjectRootId> {
    roots
        .iter()
        .filter(|root| root.approved_candidate)
        .map(|root| root.root.clone())
        .collect()
}

/// Deterministic marker list for one root.
pub fn markers_for(
    assignments: &BTreeMap<String, Vec<omni_plugin::InferenceRoot>>,
    activation: &str,
    root: &ProjectRootId,
) -> Vec<WorkspacePath> {
    assignments
        .get(activation)
        .and_then(|roots| roots.iter().find(|entry| &entry.root == root))
        .map(|entry| entry.markers.clone())
        .unwrap_or_default()
}

#[cfg(test)]
mod narrowed_tests {
    use super::*;

    fn project(name: &str) -> FinalProject {
        FinalProject {
            name: name.into(),
            description: None,
            meta: None,
            env: None,
            cache: None,
            dependencies: Vec::new(),
            output_logs: None,
            tasks: BTreeMap::new(),
        }
    }

    fn root(value: &str) -> ProjectRootId {
        ProjectRootId::try_from(value.to_owned()).unwrap()
    }

    #[tokio::test]
    async fn narrowed_final_projects_deny_an_explicit_outside_subject() {
        let inner = StaticFinalProjects {
            projects: BTreeMap::from([(root("apps/a"), project("a"))]),
        };
        let service = NarrowedFinalProjects {
            inner: Arc::new(inner),
            allowed: BTreeSet::from([root("apps/a")]),
        };
        let denied = service
            .final_projects(FinalProjectQueryRequest {
                queries: vec![omni_plugin::PageQuery {
                    root: Some(root("apps/b")),
                    page: omni_plugin::Page {
                        limit: 1,
                        cursor: None,
                    },
                }],
            })
            .await
            .expect_err("explicit subject outside the view is denied");
        assert_eq!(denied.kind, omni_plugin::ErrorKind::ClaimAccessDenied);
    }
}
