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
    FinalProjectQueryRequest, FinalProjectQueryResponse, IndexEntry, IndexView,
    LimitId, LimitViolation, ListObservation, ListRequest,
    ProjectDiscoveryError, ProjectRootId, TrackedInputs, WorkspacePath,
};

use crate::budget::{BudgetConfig, BudgetLedger};

/// An index view with no entries. Filter handlers that do not use the index can
/// still be scheduled.
pub struct EmptyIndex;

#[async_trait]
impl IndexView for EmptyIndex {
    async fn list(
        &self,
        _request: ListRequest,
    ) -> Result<ListObservation, ProjectDiscoveryError> {
        Ok(ListObservation {
            entries: Vec::<IndexEntry>::new(),
            next: None,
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

/// Budget view backed by the command ledger.
pub struct StageBudget {
    ledger: Arc<Mutex<BudgetLedger>>,
    activation: String,
    limits: BTreeMap<LimitId, u64>,
}

impl StageBudget {
    pub fn new(
        config: &BudgetConfig,
        activation: impl Into<String>,
        limits: BTreeMap<LimitId, u64>,
    ) -> (Arc<Mutex<BudgetLedger>>, Self) {
        let ledger = Arc::new(Mutex::new(BudgetLedger::new(config.clone())));
        let budget = Self {
            ledger: ledger.clone(),
            activation: activation.into(),
            limits,
        };
        (ledger, budget)
    }

    pub fn from_shared(
        ledger: Arc<Mutex<BudgetLedger>>,
        activation: impl Into<String>,
        limits: BTreeMap<LimitId, u64>,
    ) -> Self {
        Self {
            ledger,
            activation: activation.into(),
            limits,
        }
    }
}

#[async_trait]
impl Budget for StageBudget {
    async fn remaining(&self, _limit: LimitId) -> Result<u64, BudgetError> {
        let ledger = self.ledger.lock().expect("budget ledger poisoned");
        Ok(ledger.remaining_plugin(&self.activation))
    }

    async fn check(
        &self,
        limit: LimitId,
        amount: u64,
    ) -> Result<u64, BudgetError> {
        let mut ledger = self.ledger.lock().expect("budget ledger poisoned");
        let remaining = ledger.remaining_plugin(&self.activation);
        if amount > remaining {
            return Err(BudgetError::Exceeded(LimitViolation {
                limit,
                configured: remaining,
                observed: amount,
            }));
        }
        ledger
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
                _ => BudgetError::MissingLimit(limit),
            })?;
        let _ = &self.limits;
        Ok(remaining.saturating_sub(amount))
    }
}

/// A frozen catalog of roots for resolution/observe queries.
#[derive(Debug, Clone, Default)]
pub struct StaticCatalog {
    pub roots: Vec<omni_plugin::CatalogRoot>,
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
        let start = 0usize;
        let items = self
            .roots
            .iter()
            .skip(start)
            .take(limit)
            .cloned()
            .collect::<Vec<_>>();
        let next = (start + items.len() < self.roots.len())
            .then(|| omni_plugin::Cursor::new(Vec::new()));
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
            let items: Vec<FinalProject> = match &query.root {
                Some(root) => {
                    self.projects.get(root).cloned().into_iter().collect()
                }
                None => self.projects.values().cloned().collect(),
            };
            let limit = query.page.limit as usize;
            let page = items.into_iter().take(limit).collect();
            results.push(omni_plugin::FinalProjectPage {
                items: page,
                next: None,
            });
        }
        Ok(FinalProjectQueryResponse { results })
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
