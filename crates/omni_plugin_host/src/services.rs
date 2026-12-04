//! Host-side service implementations used by the scheduler.
//!
//! These are deliberately minimal: P06 wires the typed views, while P08 owns
//! the real index, tracked-input, catalog and final-project services.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use omni_plugin::{
    Budget, BudgetError, CatalogQueries, CatalogQueryRequest,
    CatalogQueryResponse, FinalProject, FinalProjectQueries,
    FinalProjectQueryRequest, FinalProjectQueryResponse, IndexView, LimitId,
    LimitViolation, ListObservation, ListRequest, ProjectDiscoveryError,
    ProjectRootId, TrackedInputs, WorkspacePath,
};

use crate::budget::BudgetLedger;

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

/// Budget view backed by the command ledger and the configured finite limits.
pub struct StageBudget {
    ledger: Arc<Mutex<BudgetLedger>>,
    activation: String,
    limits: BTreeMap<LimitId, u64>,
    used: Mutex<BTreeMap<LimitId, u64>>,
}

impl StageBudget {
    pub fn from_shared(
        ledger: Arc<Mutex<BudgetLedger>>,
        activation: impl Into<String>,
        limits: BTreeMap<LimitId, u64>,
    ) -> Self {
        Self {
            ledger,
            activation: activation.into(),
            limits,
            used: Mutex::new(BTreeMap::new()),
        }
    }

    fn limit_ceiling(&self, limit: LimitId) -> Result<u64, BudgetError> {
        self.limits
            .get(&limit)
            .copied()
            .ok_or(BudgetError::MissingLimit(limit))
    }

    fn limit_used(&self, limit: LimitId) -> u64 {
        self.used
            .lock()
            .expect("budget usage poisoned")
            .get(&limit)
            .copied()
            .unwrap_or(0)
    }

    fn remaining_for(
        &self,
        limit: LimitId,
        ceiling: u64,
    ) -> Result<u64, BudgetError> {
        let ledger = self.ledger.lock().expect("budget ledger poisoned");
        let host = ledger.remaining_host();
        let plugin = ledger.remaining_plugin(&self.activation);
        let limit_remaining = ceiling.saturating_sub(self.limit_used(limit));
        Ok(host.min(plugin).min(limit_remaining))
    }
}

#[async_trait]
impl Budget for StageBudget {
    async fn remaining(&self, limit: LimitId) -> Result<u64, BudgetError> {
        let ceiling = self.limit_ceiling(limit)?;
        self.remaining_for(limit, ceiling)
    }

    async fn check(
        &self,
        limit: LimitId,
        amount: u64,
    ) -> Result<u64, BudgetError> {
        let ceiling = self.limit_ceiling(limit)?;
        let remaining = self.remaining_for(limit, ceiling)?;
        let used = self.limit_used(limit).saturating_add(amount);
        if amount > remaining {
            return Err(BudgetError::Exceeded(LimitViolation {
                limit,
                configured: ceiling,
                observed: used,
            }));
        }
        {
            let mut budgets =
                self.ledger.lock().expect("budget ledger poisoned");
            budgets
                .charge_work(&self.activation, amount)
                .map_err(|error| match error {
                    crate::error::StageError::BudgetExhausted {
                        configured,
                        observed,
                        ..
                    } => BudgetError::Exceeded(LimitViolation {
                        limit,
                        configured,
                        observed,
                    }),
                    crate::error::StageError::MissingLimit { limit } => {
                        BudgetError::MissingLimit(limit)
                    }
                    _other => BudgetError::Exceeded(LimitViolation {
                        limit,
                        configured: ceiling,
                        observed: used,
                    }),
                })?;
        }
        self.used
            .lock()
            .expect("budget usage poisoned")
            .insert(limit, used);
        Ok(remaining.saturating_sub(amount))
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
pub struct NarrowedCatalog<'a> {
    pub inner: &'a StaticCatalog,
    pub allowed: BTreeSet<ProjectRootId>,
}

#[async_trait]
impl CatalogQueries for NarrowedCatalog<'_> {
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
pub struct NarrowedFinalProjects<'a> {
    pub inner: &'a StaticFinalProjects,
    pub allowed: BTreeSet<ProjectRootId>,
}

#[async_trait]
impl FinalProjectQueries for NarrowedFinalProjects<'_> {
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
mod tests {
    use super::*;
    use crate::budget::{BudgetConfig, BudgetLedger};

    #[tokio::test]
    async fn stage_budget_enforces_limit_host_and_plugin_ceilings() {
        let ledger = Arc::new(Mutex::new(BudgetLedger::new(
            BudgetConfig::new(5, 4, 4, 0),
        )));
        let limits = BTreeMap::from([(LimitId::MaxPageSize, 2)]);
        let budget = StageBudget::from_shared(ledger.clone(), "a", limits);
        assert_eq!(budget.remaining(LimitId::MaxPageSize).await.unwrap(), 2);
        budget.check(LimitId::MaxPageSize, 2).await.unwrap();
        assert_eq!(budget.remaining(LimitId::MaxPageSize).await.unwrap(), 0);
        assert!(matches!(
            budget.check(LimitId::MaxPageSize, 1).await,
            Err(BudgetError::Exceeded(_))
        ));
        assert!(matches!(
            budget.remaining(LimitId::MaxPathBytes).await,
            Err(BudgetError::MissingLimit(LimitId::MaxPathBytes))
        ));
    }

    #[tokio::test]
    async fn stage_budget_reports_host_exhaustion_before_the_limit() {
        let ledger = Arc::new(Mutex::new(BudgetLedger::new(
            BudgetConfig::new(1, 10, 4, 0),
        )));
        let limits = BTreeMap::from([(LimitId::MaxPageSize, 10)]);
        let budget = StageBudget::from_shared(ledger, "a", limits);
        assert!(matches!(
            budget.check(LimitId::MaxPageSize, 2).await,
            Err(BudgetError::Exceeded(_))
        ));
    }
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
            inner: &inner,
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
