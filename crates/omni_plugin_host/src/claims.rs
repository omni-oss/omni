//! Claim and catalog query authorization, filtering and cursor paging.
//!
//! Authorization is per `(claim type, package system, view)` pair. A binding
//! selects the producer; it is not the grant. `read.claims` gates slot views,
//! `read.contributions` gates the prior-contribution view only.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use omni_plugin::{
    AuthorizedView, Claim, ClaimKind, ClaimPage, ClaimPublisher, ClaimQueries,
    ClaimQuery, ClaimQueryAuthorization, ClaimQueryContext, ClaimQueryRequest,
    ClaimQueryResponse, ClaimRow, ClaimScope, Cursor, CursorBinding,
    CursorState, DependencyResolutionKind, ErrorDetail, ErrorKind, LimitScope,
    LimitUnit, PackageDependencySelector, PackageIdentitySelector,
    PackageSystem, Page, PresentedCursor, ProjectDiscoveryError, ProjectRootId,
    PublisherView, QueryError, QueryErrorKind, QueryStage, RawClaimRow,
    WorkspaceMembershipSelector, WorkspacePath, claim_pipeline,
    classify_claim_request,
};
use semver::Version;
use serde::Serialize;

use crate::activation::{Activation, ActivationGraph};
use crate::budget::BudgetLedger;
use crate::error::StageError;

/// Build the query authorization for one activation.
pub fn build_authorization(
    graph: &ActivationGraph,
    activation: &Activation,
    assigned_roots: &BTreeMap<String, BTreeSet<ProjectRootId>>,
) -> ClaimQueryAuthorization {
    let mut auth = ClaimQueryAuthorization::default();

    let published_kinds: Vec<ClaimKind> = activation
        .publishes_claims()
        .iter()
        .copied()
        .map(Into::into)
        .collect();
    let consumed_kinds: Vec<ClaimKind> = activation
        .consumes_claims()
        .iter()
        .copied()
        .map(Into::into)
        .collect();
    auth.declared_claims.extend(published_kinds.iter().copied());
    auth.declared_claims.extend(consumed_kinds.iter().copied());

    let self_systems: Vec<PackageSystem> = activation
        .module
        .package_systems
        .publishes
        .iter()
        .map(|system| PackageSystem::from(system.clone()))
        .collect();
    let self_roots = assigned_roots
        .get(&activation.effective_id)
        .cloned()
        .unwrap_or_default();
    for kind in &published_kinds {
        for system in &self_systems {
            let view = PublisherView::SelfView {};
            auth.authorized_views.insert(AuthorizedView {
                claim: *kind,
                package_system: system.clone(),
                view: view.clone(),
            });
            for root in &self_roots {
                auth.view_subjects.insert((
                    *kind,
                    system.clone(),
                    view.clone(),
                    root.clone(),
                ));
            }
        }
    }

    let consumed_systems: Vec<PackageSystem> = activation
        .module
        .package_systems
        .consumes
        .iter()
        .map(|system| PackageSystem::from(system.clone()))
        .collect();
    for binding in activation.bindings.values() {
        if !binding.read_claims {
            continue;
        }
        let Some(producer) = graph.get(&binding.producer) else {
            continue;
        };
        auth.bound_slots.insert(binding.slot.clone());
        let producer_systems: Vec<PackageSystem> = producer
            .module
            .package_systems
            .publishes
            .iter()
            .map(|system| PackageSystem::from(system.clone()))
            .collect();
        let published: BTreeSet<&str> =
            producer_systems.iter().map(PackageSystem::as_str).collect();
        let intersection: Vec<PackageSystem> = consumed_systems
            .iter()
            .filter(|system| published.contains(system.as_str()))
            .cloned()
            .collect();
        if intersection.is_empty() {
            continue;
        }
        let producer_kinds: std::collections::HashSet<ClaimKind> = producer
            .publishes_claims()
            .iter()
            .copied()
            .map(Into::into)
            .collect();
        let slot_kinds: Vec<ClaimKind> = consumed_kinds
            .iter()
            .copied()
            .filter(|kind| producer_kinds.contains(kind))
            .collect();
        if slot_kinds.is_empty() {
            continue;
        }
        for kind in &slot_kinds {
            for system in &intersection {
                auth.authorized_views.insert(AuthorizedView {
                    claim: *kind,
                    package_system: system.clone(),
                    view: PublisherView::Slot {
                        slot: binding.slot.clone(),
                    },
                });
            }
        }
        let producer_roots = assigned_roots
            .get(&binding.producer)
            .cloned()
            .unwrap_or_default();
        for kind in &slot_kinds {
            for system in &intersection {
                for root in &producer_roots {
                    auth.view_subjects.insert((
                        *kind,
                        system.clone(),
                        PublisherView::Slot {
                            slot: binding.slot.clone(),
                        },
                        root.clone(),
                    ));
                }
            }
        }
    }

    auth
}

/// Add the *exposed* subject of each visible row to `view_subjects`.
///
/// Explicit selectors name `package-identity.project_root`,
/// `workspace-membership.member_root` or `package-dependency.source_root`, not
/// the publisher's assigned root. Supporting claims may describe any root.
pub fn add_row_subjects(
    auth: &mut ClaimQueryAuthorization,
    activation_id: &str,
    bindings: &BTreeMap<String, String>,
    rows: &[RawClaimRow],
) {
    for row in rows {
        let kind = claim_kind(&row.claim);
        let system = row.claim.package_system();
        let Some(subject) =
            omni_plugin::observe_subject(&row.claim).and_then(|path| {
                ProjectRootId::try_from(path.as_str().to_owned()).ok()
            })
        else {
            continue;
        };
        for view in &auth.authorized_views {
            if view.claim != kind || &view.package_system != system {
                continue;
            }
            let visible = match &view.view {
                PublisherView::SelfView {} => {
                    row.publisher_activation == activation_id
                }
                PublisherView::Slot { slot } => {
                    bindings.get(slot) == Some(&row.publisher_activation)
                }
            };
            if visible {
                auth.view_subjects.insert((
                    kind,
                    system.clone(),
                    view.view.clone(),
                    subject.clone(),
                ));
            }
        }
    }
}

fn claim_kind(claim: &Claim) -> ClaimKind {
    match claim {
        Claim::PackageIdentity { .. } => ClaimKind::PackageIdentity,
        Claim::WorkspaceMembership { .. } => ClaimKind::WorkspaceMembership,
        Claim::PackageDependency { .. } => ClaimKind::PackageDependency,
    }
}

/// A frozen claim view for one invocation.
#[derive(Clone)]
pub struct ClaimStage {
    pub activation: String,
    pub stage: QueryStage,
    pub api: Version,
    pub snapshot_id: String,
    pub grants_id: String,
    pub bindings: BTreeMap<String, String>,
    pub auth: ClaimQueryAuthorization,
    pub rows: Vec<RawClaimRow>,
    pub limits: omni_plugin::Limits,
    invocation_id: String,
    /// Host-issued cursors for this invocation only. The token is an opaque key,
    /// not a serialized binding, so position/query authority stays in the host.
    cursor_state: Arc<Mutex<BTreeMap<Vec<u8>, CursorBinding>>>,
    /// Monotonic per-invocation cursor id, so two queries in one invocation
    /// cannot collide even when their query index and position match.
    cursor_seq: Arc<Mutex<u64>>,
    /// Fatal query errors a handler must not be able to ignore.
    fatal_errors: Arc<Mutex<Vec<QueryError>>>,
    /// Command/activation work ledger charged for scans and serialization.
    budget: Option<Arc<Mutex<BudgetLedger>>>,
}

static NEXT_INVOCATION: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

impl ClaimStage {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        activation: String,
        stage: QueryStage,
        api: Version,
        snapshot_id: String,
        grants_id: String,
        bindings: BTreeMap<String, String>,
        auth: ClaimQueryAuthorization,
        rows: Vec<RawClaimRow>,
        limits: omni_plugin::Limits,
    ) -> Self {
        let invocation =
            NEXT_INVOCATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self {
            activation,
            stage,
            api,
            snapshot_id,
            grants_id,
            bindings,
            auth,
            rows,
            limits,
            invocation_id: format!("claim-invocation-{invocation}"),
            cursor_state: Arc::new(Mutex::new(BTreeMap::new())),
            cursor_seq: Arc::new(Mutex::new(0)),
            fatal_errors: Arc::new(Mutex::new(Vec::new())),
            budget: None,
        }
    }

    /// A canonical, order-independent digest of the frozen claim rows.
    ///
    /// Cursors and cache identity carry this fixed-size digest, never the full
    /// canonical JSON of every claim.
    pub fn snapshot_fingerprint(rows: &[RawClaimRow]) -> String {
        let mut canonical: Vec<String> = rows
            .iter()
            .map(|row| {
                serde_json::to_string(&(
                    &row.publisher_activation,
                    &row.publisher_root,
                    &row.claim,
                ))
                .expect("claim row serializes")
            })
            .collect();
        canonical.sort();
        let serialized =
            serde_json::to_vec(&canonical).expect("snapshot serializes");
        blake3::hash(&serialized).to_hex().to_string()
    }

    /// A canonical digest of every authorization input a hook can observe.
    ///
    /// The assigned-root projection is already materialized into
    /// `view_subjects`/`observation_subjects`; `ClaimStage` does not retain the
    /// raw assignment map. Sorted serialization makes set iteration order
    /// irrelevant while a changed authorized view still changes the digest.
    pub fn authorization_digest(&self) -> String {
        let mut parts = Vec::new();
        for kind in &self.auth.declared_claims {
            parts.push(
                serde_json::to_string(&("declared", kind)).expect("kind"),
            );
        }
        for slot in &self.auth.bound_slots {
            parts.push(serde_json::to_string(&("slot", slot)).expect("slot"));
        }
        for view in &self.auth.authorized_views {
            parts.push(
                serde_json::to_string(&(
                    "view",
                    view.claim,
                    &view.package_system,
                    &view.view,
                ))
                .expect("view"),
            );
        }
        for (kind, system, view, root) in &self.auth.view_subjects {
            parts.push(
                serde_json::to_string(&("subject", kind, system, view, root))
                    .expect("subject"),
            );
        }
        for root in &self.auth.observation_subjects {
            parts.push(
                serde_json::to_string(&("observation", root)).expect("obs"),
            );
        }
        for (slot, producer) in &self.bindings {
            parts.push(
                serde_json::to_string(&("binding", slot, producer))
                    .expect("binding"),
            );
        }
        parts.push(
            serde_json::to_string(&("grants", &self.grants_id))
                .expect("grants"),
        );
        parts.push(
            serde_json::to_string(&("stage", self.stage)).expect("stage"),
        );
        parts.sort();
        let encoded = serde_json::to_vec(&parts).expect("parts");
        blake3::hash(&encoded).to_hex().to_string()
    }

    /// Fresh host continuation state for one physical invocation. Semantic
    /// fields are shared; cursors and recorded errors start empty.
    pub fn fresh_invocation(&self) -> Self {
        let invocation =
            NEXT_INVOCATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self {
            activation: self.activation.clone(),
            stage: self.stage,
            api: self.api.clone(),
            snapshot_id: self.snapshot_id.clone(),
            grants_id: self.grants_id.clone(),
            bindings: self.bindings.clone(),
            auth: self.auth.clone(),
            rows: self.rows.clone(),
            limits: self.limits.clone(),
            invocation_id: format!("claim-invocation-{invocation}"),
            cursor_state: Arc::new(Mutex::new(BTreeMap::new())),
            cursor_seq: Arc::new(Mutex::new(0)),
            fatal_errors: Arc::new(Mutex::new(Vec::new())),
            budget: self.budget.clone(),
        }
    }

    pub fn with_budget(mut self, budget: Arc<Mutex<BudgetLedger>>) -> Self {
        self.budget = Some(budget);
        self
    }

    /// The first fatal query error observed by the handler, if any.
    pub fn first_error(&self) -> Option<QueryError> {
        self.fatal_errors
            .lock()
            .expect("claim errors poisoned")
            .first()
            .cloned()
    }

    fn charge_query_work(&self, work: u64) -> Result<(), QueryError> {
        let Some(ledger) = &self.budget else {
            return Ok(());
        };
        let mut ledger = ledger.lock().expect("budget ledger poisoned");
        ledger
            .try_charge_work(&self.activation, work)
            .map_err(|error| {
                let (configured, observed) = match error {
                    StageError::BudgetExhausted {
                        configured,
                        observed,
                        ..
                    } => (configured, observed),
                    StageError::MissingLimit { limit } => {
                        return QueryError::missing_limit(limit);
                    }
                    _ => (work, work),
                };
                QueryError {
                    kind: QueryErrorKind::LimitExceeded,
                    detail: Some(ErrorDetail {
                        scope: Some(LimitScope::Command),
                        unit: Some(LimitUnit::Units),
                        configured: Some(configured),
                        observed: Some(observed),
                        ..ErrorDetail::default()
                    }),
                }
            })
    }

    fn record_error(&self, error: &QueryError) {
        self.fatal_errors
            .lock()
            .expect("claim errors poisoned")
            .push(error.clone());
    }
}

#[async_trait]
impl ClaimQueries for ClaimStage {
    async fn claims(
        &self,
        request: ClaimQueryRequest,
    ) -> Result<ClaimQueryResponse, ProjectDiscoveryError> {
        let result = self.query(request);
        if let Err(error) = &result {
            self.record_error(error);
        }
        result.map_err(query_error_to_discovery)
    }
}

impl ClaimStage {
    pub fn query(
        &self,
        request: ClaimQueryRequest,
    ) -> Result<ClaimQueryResponse, QueryError> {
        let max_page_bytes = self
            .limits
            .require(omni_plugin::LimitId::MaxPageBytes)
            .map_err(|_| {
                QueryError::missing_limit(omni_plugin::LimitId::MaxPageBytes)
            })?;
        let max_queries = self
            .limits
            .require(omni_plugin::LimitId::MaxQueriesPerCall)
            .map_err(|_| {
                QueryError::missing_limit(
                    omni_plugin::LimitId::MaxQueriesPerCall,
                )
            })?;
        if request.queries.len() as u64 > max_queries {
            return Err(QueryError::limit_exceeded(
                omni_plugin::LimitViolation {
                    limit: omni_plugin::LimitId::MaxQueriesPerCall,
                    configured: max_queries,
                    observed: request.queries.len() as u64,
                },
            ));
        }
        let max_page = self
            .limits
            .require(omni_plugin::LimitId::MaxPageSize)
            .map_err(|_| {
            QueryError::missing_limit(omni_plugin::LimitId::MaxPageSize)
        })?;
        // Page shape is a query error and must win over cursor validation.
        for query in &request.queries {
            query_page(query).validate(max_page)?;
        }

        let mut filtered = Vec::with_capacity(request.queries.len());
        let mut presented = Vec::with_capacity(request.queries.len());
        for query in &request.queries {
            // Charge the scan this query actually starts before touching the
            // snapshot. A later query that is never reached is never charged.
            self.charge_query_work(self.rows.len() as u64)?;
            let rows = self.rows_for(query);
            let page = query_page(query);
            let fingerprint = query_fingerprint(query);
            if let Some(cursor) = &page.cursor {
                let binding = self
                    .cursor_state
                    .lock()
                    .expect("claim cursor state poisoned")
                    .get(&cursor.token)
                    .cloned();
                let Some(binding) = binding else {
                    return Err(QueryError::invalid_cursor(None));
                };
                let expected = CursorBinding::for_request(
                    &self.activation,
                    self.stage,
                    self.api.clone(),
                    None,
                    &self.snapshot_id,
                    &self.grants_id,
                    &fingerprint,
                    page.limit,
                    binding.position,
                );
                presented.push(Some(PresentedCursor {
                    state: CursorState {
                        cursor: cursor.clone(),
                        binding,
                    },
                    expected,
                }));
            } else {
                presented.push(None);
            }
            filtered.push(rows);
        }

        let context = ClaimQueryContext {
            auth: &self.auth,
            limits: &self.limits,
            presented_cursors: &presented,
            result_counts: &filtered
                .iter()
                .map(|rows| rows.len())
                .collect::<Vec<_>>(),
        };
        classify_claim_request(&request, &context)?;

        let mut results = Vec::with_capacity(request.queries.len());
        for (index, query) in request.queries.iter().enumerate() {
            let page = query_page(query);
            let rows = &filtered[index];
            let start = presented[index]
                .as_ref()
                .map(|cursor| cursor.state.binding.position as usize)
                .unwrap_or(0);
            let sizes: Vec<usize> = rows
                .iter()
                .map(|row| {
                    serde_json::to_vec(row)
                        .map(|bytes| bytes.len())
                        .unwrap_or(usize::MAX)
                })
                .collect();
            let packed = omni_plugin::pack_page_by_size(
                &sizes,
                page.limit,
                max_page_bytes,
                start,
            );
            if let Some(error) = packed.error {
                return Err(error);
            }
            let end = (start + packed.count).min(rows.len());
            let items: Vec<ClaimRow> = rows
                .get(start..end)
                .map(<[ClaimRow]>::to_vec)
                .unwrap_or_default();
            let next = if packed.next {
                let binding = CursorBinding::for_request(
                    &self.activation,
                    self.stage,
                    self.api.clone(),
                    None,
                    &self.snapshot_id,
                    &self.grants_id,
                    &query_fingerprint(query),
                    page.limit,
                    end as u64,
                );
                let sequence = {
                    let mut sequence = self
                        .cursor_seq
                        .lock()
                        .expect("claim cursor sequence poisoned");
                    *sequence += 1;
                    *sequence
                };
                let token =
                    format!("{}:{}", self.invocation_id, sequence).into_bytes();
                self.cursor_state
                    .lock()
                    .expect("claim cursor state poisoned")
                    .insert(token.clone(), binding);
                Some(Cursor::new(token))
            } else {
                None
            };
            results.push(ClaimPage { items, next });
        }
        Ok(ClaimQueryResponse { results })
    }

    fn rows_for(&self, query: &ClaimQuery) -> Vec<ClaimRow> {
        let raw = self
            .rows
            .iter()
            .filter(|row| matches_selector(&row.claim, query))
            .cloned()
            .collect();
        if self.stage == QueryStage::Observation {
            return omni_plugin::observe_claim_pipeline(
                raw,
                &self.bindings,
                &self.auth,
                &self.activation,
                query_scope(query),
            );
        }
        claim_pipeline(
            raw,
            &self.bindings,
            &self.auth,
            &self.activation,
            query_scope(query),
        )
    }
}

fn query_page(query: &ClaimQuery) -> &Page {
    match query {
        ClaimQuery::PackageIdentity { page, .. }
        | ClaimQuery::WorkspaceMembership { page, .. }
        | ClaimQuery::PackageDependency { page, .. } => page,
    }
}

fn query_scope(query: &ClaimQuery) -> &ClaimScope {
    match query {
        ClaimQuery::PackageIdentity { scope, .. }
        | ClaimQuery::WorkspaceMembership { scope, .. }
        | ClaimQuery::PackageDependency { scope, .. } => scope,
    }
}

fn query_fingerprint(query: &ClaimQuery) -> String {
    // The cursor token itself is not part of the normalized query; its
    // position is bound separately in `CursorBinding`.
    let mut normalized = query.clone();
    match &mut normalized {
        ClaimQuery::PackageIdentity { page, .. }
        | ClaimQuery::WorkspaceMembership { page, .. }
        | ClaimQuery::PackageDependency { page, .. } => page.cursor = None,
    }
    serde_json::to_string(&normalized).expect("claim query serializes")
}

/// Decode a claim query at the query boundary.
///
/// A malformed id or unknown bare package system is `invalid_query`, not a
/// transport decode error.
pub fn parse_claim_query(
    value: serde_json::Value,
) -> Result<ClaimQuery, QueryError> {
    serde_json::from_value(value).map_err(|_| QueryError::invalid_query())
}

/// Decode a bulk claim query at the query boundary.
pub fn parse_claim_query_request(
    value: serde_json::Value,
) -> Result<ClaimQueryRequest, QueryError> {
    serde_json::from_value(value).map_err(|_| QueryError::invalid_query())
}

fn matches_selector(claim: &Claim, query: &ClaimQuery) -> bool {
    match (claim, query) {
        (
            Claim::PackageIdentity {
                package_system,
                name,
                project_root,
                ..
            },
            ClaimQuery::PackageIdentity { filter, .. },
        ) => {
            matches_package_identity(package_system, name, project_root, filter)
        }
        (
            Claim::WorkspaceMembership {
                package_system,
                workspace_root,
                member_root,
            },
            ClaimQuery::WorkspaceMembership { filter, .. },
        ) => matches_membership(
            package_system,
            workspace_root,
            member_root,
            filter,
        ),
        (
            Claim::PackageDependency {
                package_system,
                source_root,
                dependency_name,
                resolution,
                ..
            },
            ClaimQuery::PackageDependency { filter, .. },
        ) => matches_dependency(
            package_system,
            source_root,
            dependency_name,
            resolution,
            filter,
        ),
        _ => false,
    }
}

fn matches_package_identity(
    package_system: &PackageSystem,
    name: &str,
    project_root: &WorkspacePath,
    filter: &PackageIdentitySelector,
) -> bool {
    filter
        .package_system
        .as_ref()
        .is_none_or(|expected| expected == package_system)
        && filter
            .name
            .as_deref()
            .is_none_or(|expected| expected == name)
        && filter
            .project_root
            .as_ref()
            .is_none_or(|expected| expected == project_root)
}

fn matches_membership(
    package_system: &PackageSystem,
    workspace_root: &WorkspacePath,
    member_root: &WorkspacePath,
    filter: &WorkspaceMembershipSelector,
) -> bool {
    filter
        .package_system
        .as_ref()
        .is_none_or(|expected| expected == package_system)
        && filter
            .workspace_root
            .as_ref()
            .is_none_or(|expected| expected == workspace_root)
        && filter
            .member_root
            .as_ref()
            .is_none_or(|expected| expected == member_root)
}

fn matches_dependency(
    package_system: &PackageSystem,
    source_root: &WorkspacePath,
    dependency_name: &str,
    resolution: &omni_plugin::DependencyResolution,
    filter: &PackageDependencySelector,
) -> bool {
    if filter
        .package_system
        .as_ref()
        .is_some_and(|expected| expected != package_system)
    {
        return false;
    }
    if filter
        .source_root
        .as_ref()
        .is_some_and(|expected| expected != source_root)
    {
        return false;
    }
    if filter
        .dependency_name
        .as_deref()
        .is_some_and(|expected| expected != dependency_name)
    {
        return false;
    }
    let Some(selector) = &filter.resolution else {
        return true;
    };
    if let Some(kind) = selector.kind {
        let actual = match resolution {
            omni_plugin::DependencyResolution::Workspace { .. } => {
                DependencyResolutionKind::Workspace
            }
            omni_plugin::DependencyResolution::External {} => {
                DependencyResolutionKind::External
            }
            omni_plugin::DependencyResolution::Unresolved { .. } => {
                DependencyResolutionKind::Unresolved
            }
        };
        if actual != kind {
            return false;
        }
    }
    if let Some(expected_root) = &selector.project_root {
        return matches!(
            resolution,
            omni_plugin::DependencyResolution::Workspace { project_root }
                if project_root == expected_root
        );
    }
    true
}

fn query_error_to_discovery(error: QueryError) -> ProjectDiscoveryError {
    let kind = match error.kind {
        QueryErrorKind::InvalidQuery => ErrorKind::InvalidQuery,
        QueryErrorKind::InvalidCursor => ErrorKind::InvalidCursor,
        QueryErrorKind::ClaimAccessDenied => ErrorKind::ClaimAccessDenied,
        QueryErrorKind::LimitExceeded => ErrorKind::LimitExceeded,
        QueryErrorKind::MissingLimit => ErrorKind::InvalidOutput,
    };
    let detail = error.detail;
    ProjectDiscoveryError {
        kind,
        message: match kind {
            ErrorKind::InvalidQuery => "invalid claim query",
            ErrorKind::InvalidCursor => "invalid claim cursor",
            ErrorKind::ClaimAccessDenied => "claim access denied",
            ErrorKind::LimitExceeded => "claim query limit exceeded",
            _ => "claim query failed",
        }
        .into(),
        root: None,
        path: None,
        detail,
        format: None,
        version: None,
    }
}

/// Rows exposed by a stored claim.
pub fn raw_row(claim: &crate::snapshot::StoredClaim) -> RawClaimRow {
    RawClaimRow {
        publisher_activation: claim.activation.clone(),
        publisher_root: claim.root.clone(),
        claim: claim.claim.clone(),
    }
}

/// Render a publisher view for diagnostics/tests.
pub fn publisher_label(view: &PublisherView) -> String {
    match view {
        PublisherView::SelfView {} => "self".into(),
        PublisherView::Slot { slot } => slot.clone(),
    }
}

/// A tiny serializer shim so `Claim` stays the semantic value in snapshots.
pub fn canonical_claim(claim: &Claim) -> String {
    serde_json::to_string(claim).unwrap_or_default()
}

#[allow(dead_code)]
fn _assert_claim_publisher(row: &ClaimRow) -> &ClaimPublisher {
    &row.publisher
}

#[allow(dead_code)]
fn _assert_serialize<T: Serialize>(_: &T) {}

#[cfg(test)]
mod authorization_tests {
    use super::*;

    fn stage() -> ClaimStage {
        ClaimStage::new(
            "a".into(),
            QueryStage::Inference,
            Version::new(0, 1, 0),
            "snapshot".into(),
            "grants".into(),
            BTreeMap::new(),
            ClaimQueryAuthorization::default(),
            Vec::new(),
            omni_plugin::Limits::default(),
        )
    }

    #[test]
    fn authorization_digest_covers_the_narrowed_view() {
        let base = stage();
        let base_digest = base.authorization_digest();

        let mut narrowed = stage();
        narrowed.auth.view_subjects.insert((
            omni_plugin::ClaimKind::PackageIdentity,
            omni_plugin::PackageSystem::Core(
                omni_plugin::PackageSystemCore::Cargo,
            ),
            omni_plugin::PublisherView::SelfView {},
            ProjectRootId::try_from("a".to_owned()).unwrap(),
        ));
        assert_ne!(base_digest, narrowed.authorization_digest());

        let mut observed = stage();
        observed
            .auth
            .observation_subjects
            .insert(ProjectRootId::try_from("a".to_owned()).unwrap());
        assert_ne!(base_digest, observed.authorization_digest());
    }
}
