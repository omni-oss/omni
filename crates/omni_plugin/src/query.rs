//! Bounded claim/catalog queries, cursors and paging.

use std::collections::{BTreeMap, HashSet};

use semver::Version;
use serde::{Deserialize, Serialize};

use crate::claim::{Claim, ClaimKind};
use crate::error::ErrorDetail;
use crate::limits::{LimitId, LimitViolation, Limits};
use crate::package_system::PackageSystem;
use crate::path::{ProjectRootId, WorkspacePath};

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub enum QueryStage {
    Filter,
    Inference,
    Resolution,
    Observation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Cursor {
    #[serde(with = "crate::state::base64_bytes")]
    pub token: Vec<u8>,
}

impl Cursor {
    pub fn new(token: Vec<u8>) -> Self {
        Self { token }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CursorBinding {
    pub activation: String,
    pub stage: QueryStage,
    pub api: Version,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mapping: Option<String>,
    pub snapshot: String,
    pub grants: String,
    pub query: String,
    pub limit: u16,
    pub position: u64,
}

impl CursorBinding {
    #[allow(clippy::too_many_arguments)]
    pub fn for_request(
        activation: &str,
        stage: QueryStage,
        api: Version,
        mapping: Option<String>,
        snapshot: &str,
        grants: &str,
        query: &str,
        limit: u16,
        stored_position: u64,
    ) -> Self {
        Self {
            activation: activation.to_owned(),
            stage,
            api,
            mapping,
            snapshot: snapshot.to_owned(),
            grants: grants.to_owned(),
            query: query.to_owned(),
            limit,
            position: stored_position,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CursorState {
    pub cursor: Cursor,
    pub binding: CursorBinding,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresentedCursor {
    pub state: CursorState,
    pub expected: CursorBinding,
}

impl PresentedCursor {
    pub fn is_valid(&self) -> bool {
        self.state.binding == self.expected
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub limit: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<Cursor>,
}

impl Page {
    pub fn validate(&self, max_page_size: u64) -> Result<(), QueryError> {
        if self.limit == 0 || u64::from(self.limit) > max_page_size {
            return Err(QueryError::invalid_query());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<ProjectRootId>,
    pub page: Page,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackedPage {
    pub count: usize,
    pub next: bool,
    pub error: Option<QueryError>,
}

pub fn pack_page_by_size(
    item_sizes: &[usize],
    limit: u16,
    max_page_bytes: u64,
    start: usize,
) -> PackedPage {
    if start >= item_sizes.len() {
        return PackedPage {
            count: 0,
            next: false,
            error: None,
        };
    }
    let mut total = 0u64;
    let mut count = 0usize;
    for (index, size) in item_sizes.iter().enumerate().skip(start) {
        if count >= usize::from(limit) {
            break;
        }
        let size = *size as u64;
        if count == 0 && size > max_page_bytes {
            return PackedPage {
                count: 0,
                next: false,
                error: Some(QueryError::limit_exceeded(LimitViolation {
                    limit: LimitId::MaxPageBytes,
                    configured: max_page_bytes,
                    observed: size,
                })),
            };
        }
        if total + size > max_page_bytes {
            break;
        }
        let _ = index;
        total += size;
        count += 1;
    }
    PackedPage {
        count,
        next: count > 0 && start + count < item_sizes.len(),
        error: None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum ClaimScope {
    #[serde(rename = "self")]
    SelfView {},
    Slot {
        slot: String,
    },
    All {},
}

impl Default for ClaimScope {
    fn default() -> Self {
        Self::All {}
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum ClaimQuery {
    PackageIdentity {
        #[serde(default)]
        scope: ClaimScope,
        #[serde(default, rename = "where")]
        filter: PackageIdentitySelector,
        page: Page,
    },
    WorkspaceMembership {
        #[serde(default)]
        scope: ClaimScope,
        #[serde(default, rename = "where")]
        filter: WorkspaceMembershipSelector,
        page: Page,
    },
    PackageDependency {
        #[serde(default)]
        scope: ClaimScope,
        #[serde(default, rename = "where")]
        filter: PackageDependencySelector,
        page: Page,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PackageIdentitySelector {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package_system: Option<PackageSystem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_root: Option<WorkspacePath>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkspaceMembershipSelector {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package_system: Option<PackageSystem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_root: Option<WorkspacePath>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member_root: Option<WorkspacePath>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PackageDependencySelector {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package_system: Option<PackageSystem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_root: Option<WorkspacePath>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dependency_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<ResolutionSelector>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ResolutionSelector {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<DependencyResolutionKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_root: Option<WorkspacePath>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DependencyResolutionKind {
    Workspace,
    External,
    Unresolved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimQueryRequest {
    pub queries: Vec<ClaimQuery>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimQueryResponse {
    pub results: Vec<ClaimPage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimPage {
    pub items: Vec<ClaimRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<Cursor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimRow {
    pub publisher: ClaimPublisher,
    pub claim: Claim,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimPublisher {
    pub view: PublisherView,
    pub root: ProjectRootId,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum PublisherView {
    #[serde(rename = "self")]
    SelfView {},
    Slot {
        slot: String,
    },
}

/// One authorized `(claim kind, package system, view)` pair.
///
/// Authorization is per pair: a view for one package system never authorizes a
/// row or selector for another.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AuthorizedView {
    pub claim: ClaimKind,
    pub package_system: PackageSystem,
    pub view: PublisherView,
}

#[derive(Debug, Clone, Default)]
pub struct ClaimQueryAuthorization {
    pub declared_claims: HashSet<ClaimKind>,
    pub bound_slots: HashSet<String>,
    pub authorized_views: HashSet<AuthorizedView>,
    pub view_subjects:
        HashSet<(ClaimKind, PackageSystem, PublisherView, ProjectRootId)>,
    pub observation_subjects: HashSet<ProjectRootId>,
}

pub struct ClaimQueryContext<'a> {
    pub auth: &'a ClaimQueryAuthorization,
    pub limits: &'a Limits,
    pub presented_cursors: &'a [Option<PresentedCursor>],
    pub result_counts: &'a [usize],
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("query failed: {kind:?}")]
pub struct QueryError {
    pub kind: QueryErrorKind,
    pub detail: Option<ErrorDetail>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryErrorKind {
    InvalidQuery,
    InvalidCursor,
    ClaimAccessDenied,
    LimitExceeded,
    MissingLimit,
}

impl QueryError {
    pub fn invalid_query() -> Self {
        Self {
            kind: QueryErrorKind::InvalidQuery,
            detail: None,
        }
    }

    pub fn missing_limit(limit: LimitId) -> Self {
        Self {
            kind: QueryErrorKind::MissingLimit,
            detail: Some(ErrorDetail {
                limit: Some(limit),
                ..ErrorDetail::default()
            }),
        }
    }

    pub fn limit_exceeded(violation: LimitViolation) -> Self {
        Self {
            kind: QueryErrorKind::LimitExceeded,
            detail: Some(ErrorDetail::limit_exceeded(
                &violation.to_error_detail(),
            )),
        }
    }

    pub fn invalid_cursor(position: Option<u64>) -> Self {
        Self {
            kind: QueryErrorKind::InvalidCursor,
            detail: Some(ErrorDetail::invalid_cursor(position)),
        }
    }

    pub fn claim_access_denied(subject: Option<String>) -> Self {
        Self {
            kind: QueryErrorKind::ClaimAccessDenied,
            detail: Some(ErrorDetail::claim_access_denied(subject)),
        }
    }
}

fn claim_kind(query: &ClaimQuery) -> crate::claim::ClaimKind {
    match query {
        ClaimQuery::PackageIdentity { .. } => {
            crate::claim::ClaimKind::PackageIdentity
        }
        ClaimQuery::WorkspaceMembership { .. } => {
            crate::claim::ClaimKind::WorkspaceMembership
        }
        ClaimQuery::PackageDependency { .. } => {
            crate::claim::ClaimKind::PackageDependency
        }
    }
}

fn query_scope(query: &ClaimQuery) -> &ClaimScope {
    match query {
        ClaimQuery::PackageIdentity { scope, .. }
        | ClaimQuery::WorkspaceMembership { scope, .. }
        | ClaimQuery::PackageDependency { scope, .. } => scope,
    }
}

fn query_package_system(query: &ClaimQuery) -> Option<&PackageSystem> {
    match query {
        ClaimQuery::PackageIdentity { filter, .. } => {
            filter.package_system.as_ref()
        }
        ClaimQuery::WorkspaceMembership { filter, .. } => {
            filter.package_system.as_ref()
        }
        ClaimQuery::PackageDependency { filter, .. } => {
            filter.package_system.as_ref()
        }
    }
}

fn explicit_subjects(query: &ClaimQuery) -> Vec<ProjectRootId> {
    let mut out = Vec::new();
    let mut push = |path: &WorkspacePath| {
        if let Ok(root) = ProjectRootId::try_from(path.as_str().to_owned()) {
            out.push(root);
        }
    };
    match query {
        ClaimQuery::PackageIdentity { filter, .. } => {
            if let Some(path) = &filter.project_root {
                push(path);
            }
        }
        ClaimQuery::WorkspaceMembership { filter, .. } => {
            if let Some(path) = &filter.member_root {
                push(path);
            }
        }
        ClaimQuery::PackageDependency { filter, .. } => {
            if let Some(path) = &filter.source_root {
                push(path);
            }
        }
    }
    out
}

fn view_matches_scope(view: &PublisherView, scope: &ClaimScope) -> bool {
    match (view, scope) {
        (PublisherView::SelfView {}, ClaimScope::SelfView {}) => true,
        (PublisherView::Slot { slot: a }, ClaimScope::Slot { slot: b }) => {
            a == b
        }
        _ => false,
    }
}

fn query_page(query: &ClaimQuery) -> &Page {
    match query {
        ClaimQuery::PackageIdentity { page, .. }
        | ClaimQuery::WorkspaceMembership { page, .. }
        | ClaimQuery::PackageDependency { page, .. } => page,
    }
}

fn validate_query_shape(
    query: &ClaimQuery,
    max_page_size: u64,
    limits: &Limits,
) -> Result<(), QueryError> {
    query_page(query).validate(max_page_size)?;
    if let Some(system) = query_package_system(query) {
        let max =
            limits
                .require(LimitId::MaxPackageSystemBytes)
                .map_err(|_| {
                    QueryError::missing_limit(LimitId::MaxPackageSystemBytes)
                })?;
        let observed = system.as_str().len() as u64;
        if observed > max {
            return Err(QueryError::limit_exceeded(LimitViolation {
                limit: LimitId::MaxPackageSystemBytes,
                configured: max,
                observed,
            }));
        }
    }
    if let ClaimQuery::PackageDependency { filter, .. } = query
        && let Some(resolution) = &filter.resolution
        && resolution.project_root.is_some()
        && matches!(
            resolution.kind,
            Some(DependencyResolutionKind::External)
                | Some(DependencyResolutionKind::Unresolved)
        )
    {
        return Err(QueryError::invalid_query());
    }
    Ok(())
}

pub fn classify_claim_request(
    request: &ClaimQueryRequest,
    ctx: &ClaimQueryContext<'_>,
) -> Result<(), QueryError> {
    if request.queries.is_empty() {
        return Err(QueryError::invalid_query());
    }
    let max_queries = ctx
        .limits
        .require(LimitId::MaxQueriesPerCall)
        .map_err(|_| QueryError::missing_limit(LimitId::MaxQueriesPerCall))?;
    if request.queries.len() as u64 > max_queries {
        return Err(QueryError::limit_exceeded(LimitViolation {
            limit: LimitId::MaxQueriesPerCall,
            configured: max_queries,
            observed: request.queries.len() as u64,
        }));
    }
    let max_page = ctx
        .limits
        .require(LimitId::MaxPageSize)
        .map_err(|_| QueryError::missing_limit(LimitId::MaxPageSize))?;
    for query in &request.queries {
        validate_query_shape(query, max_page, ctx.limits)?;
    }
    for (index, query) in request.queries.iter().enumerate() {
        if let Some(presented) =
            ctx.presented_cursors.get(index).and_then(Option::as_ref)
        {
            if !presented.is_valid() {
                return Err(QueryError::invalid_cursor(Some(
                    presented.state.binding.position,
                )));
            }
            let count =
                ctx.result_counts.get(index).copied().unwrap_or(0) as u64;
            if presented.state.binding.position > count {
                return Err(QueryError::invalid_cursor(Some(
                    presented.state.binding.position,
                )));
            }
        } else if query_page(query).cursor.is_some() {
            return Err(QueryError::invalid_cursor(None));
        }
    }
    for query in &request.queries {
        let kind = claim_kind(query);
        let scope = query_scope(query);
        let requested_system = query_package_system(query);
        for subject in explicit_subjects(query) {
            let authorized = ctx.auth.view_subjects.iter().any(
                |(claim, system, view, root)| {
                    *claim == kind
                        && root == &subject
                        && requested_system
                            .is_none_or(|requested| requested == system)
                        && (matches!(scope, ClaimScope::All {})
                            || view_matches_scope(view, scope))
                },
            );
            if !authorized {
                return Err(QueryError::claim_access_denied(Some(
                    subject.to_string(),
                )));
            }
        }
        if !ctx.auth.declared_claims.contains(&kind) {
            return Err(QueryError::claim_access_denied(None));
        }
        match query_scope(query) {
            ClaimScope::SelfView {} => {
                if !self_view_authorized(ctx.auth, kind, requested_system) {
                    return Err(QueryError::claim_access_denied(None));
                }
            }
            ClaimScope::Slot { slot } => {
                if !ctx.auth.bound_slots.contains(slot)
                    || !slot_view_authorized(
                        ctx.auth,
                        kind,
                        requested_system,
                        slot,
                    )
                {
                    return Err(QueryError::claim_access_denied(None));
                }
            }
            ClaimScope::All {} => {
                // `all` is denied only when the type has no authorized
                // `(view, system)` pair at all. A system filter that matches
                // no authorized pair is an empty success once any pair exists.
                if !ctx
                    .auth
                    .authorized_views
                    .iter()
                    .any(|view| view.claim == kind)
                {
                    return Err(QueryError::claim_access_denied(None));
                }
            }
        }
    }
    Ok(())
}

/// Whether a self selector is authorized, optionally narrowed to one system.
fn self_view_authorized(
    auth: &ClaimQueryAuthorization,
    kind: ClaimKind,
    requested_system: Option<&PackageSystem>,
) -> bool {
    auth.authorized_views.iter().any(|view| {
        view.claim == kind
            && matches!(view.view, PublisherView::SelfView {})
            && requested_system
                .is_none_or(|requested| requested == &view.package_system)
    })
}

/// Whether a slot selector is authorized, optionally narrowed to one system.
fn slot_view_authorized(
    auth: &ClaimQueryAuthorization,
    kind: ClaimKind,
    requested_system: Option<&PackageSystem>,
    slot: &str,
) -> bool {
    auth.authorized_views.iter().any(|view| {
        view.claim == kind
            && matches!(&view.view, PublisherView::Slot { slot: bound } if bound == slot)
            && requested_system
                .is_none_or(|requested| requested == &view.package_system)
    })
}

pub fn classify_claim_query(
    query: &ClaimQuery,
    index: usize,
    ctx: &ClaimQueryContext<'_>,
) -> Result<(), QueryError> {
    let request = ClaimQueryRequest {
        queries: vec![query.clone()],
    };
    let single = ClaimQueryContext {
        auth: ctx.auth,
        limits: ctx.limits,
        presented_cursors: ctx
            .presented_cursors
            .get(index)
            .map(std::slice::from_ref)
            .unwrap_or(&[]),
        result_counts: ctx
            .result_counts
            .get(index)
            .map(std::slice::from_ref)
            .unwrap_or(&[]),
    };
    classify_claim_request(&request, &single)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogQueryRequest {
    pub page: Page,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogQueryResponse {
    pub items: Vec<CatalogRoot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<Cursor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogRoot {
    pub root: ProjectRootId,
    pub explicit: ExplicitProjectKind,
    pub inference_mode: InferenceMode,
    pub approved_candidate: bool,
    pub accepted_by_self: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExplicitProjectKind {
    None,
    Project,
    Base,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InferenceMode {
    Extend,
    Replace,
}

pub fn classify_catalog_query(
    page: &Page,
    index: usize,
    ctx: &ClaimQueryContext<'_>,
) -> Result<(), QueryError> {
    let max_page = ctx
        .limits
        .require(LimitId::MaxPageSize)
        .map_err(|_| QueryError::missing_limit(LimitId::MaxPageSize))?;
    page.validate(max_page)?;
    if let Some(presented) =
        ctx.presented_cursors.get(index).and_then(Option::as_ref)
    {
        if !presented.is_valid() {
            return Err(QueryError::invalid_cursor(Some(
                presented.state.binding.position,
            )));
        }
        let count = ctx.result_counts.get(index).copied().unwrap_or(0) as u64;
        if presented.state.binding.position > count {
            return Err(QueryError::invalid_cursor(Some(
                presented.state.binding.position,
            )));
        }
    } else if page.cursor.is_some() {
        return Err(QueryError::invalid_cursor(None));
    }
    Ok(())
}

pub fn classify_observe_subject(
    root: Option<&ProjectRootId>,
    ctx: &ClaimQueryContext<'_>,
) -> Result<(), QueryError> {
    if let Some(root) = root
        && !ctx.auth.observation_subjects.contains(root)
    {
        return Err(QueryError::claim_access_denied(Some(root.to_string())));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawClaimRow {
    pub publisher_activation: String,
    pub publisher_root: ProjectRootId,
    pub claim: Claim,
}

pub fn coalesce_raw_claims(raw: &mut Vec<RawClaimRow>) {
    let mut seen = HashSet::new();
    raw.retain(|row| {
        seen.insert((
            row.publisher_activation.clone(),
            row.publisher_root.clone(),
            serde_json::to_string(&row.claim).unwrap_or_default(),
        ))
    });
}

pub fn sort_claim_rows(rows: &mut [ClaimRow]) {
    rows.sort_by(|a, b| {
        a.claim
            .sort_key()
            .cmp(&b.claim.sort_key())
            .then_with(|| {
                view_rank(&a.publisher.view).cmp(&view_rank(&b.publisher.view))
            })
            .then_with(|| a.publisher.root.cmp(&b.publisher.root))
    });
}

fn claim_kind_of(claim: &Claim) -> crate::claim::ClaimKind {
    match claim {
        Claim::PackageIdentity { .. } => {
            crate::claim::ClaimKind::PackageIdentity
        }
        Claim::WorkspaceMembership { .. } => {
            crate::claim::ClaimKind::WorkspaceMembership
        }
        Claim::PackageDependency { .. } => {
            crate::claim::ClaimKind::PackageDependency
        }
    }
}

fn view_rank(view: &PublisherView) -> (u8, &str) {
    match view {
        PublisherView::SelfView {} => (0, ""),
        PublisherView::Slot { slot } => (1, slot.as_str()),
    }
}

pub fn coalesce_exact_duplicates(rows: &mut Vec<ClaimRow>) {
    let mut seen = HashSet::new();
    rows.retain(|row| {
        seen.insert((
            serde_json::to_string(&row.publisher).unwrap_or_default(),
            serde_json::to_string(&row.claim).unwrap_or_default(),
        ))
    });
}

/// Renders a row in an `all` view through self or the smallest authorized slot
/// for the row's `(claim kind, package system)` pair.
pub fn render_all_view(
    bindings: &BTreeMap<String, String>,
    authorized_views: &HashSet<AuthorizedView>,
    claim: ClaimKind,
    package_system: &PackageSystem,
    producer_activation: &str,
    querying_activation: &str,
) -> Option<PublisherView> {
    if producer_activation == querying_activation
        && authorized_views.contains(&AuthorizedView {
            claim,
            package_system: package_system.clone(),
            view: PublisherView::SelfView {},
        })
    {
        return Some(PublisherView::SelfView {});
    }
    bindings
        .iter()
        .filter(|(slot, producer)| {
            producer.as_str() == producer_activation
                && authorized_views.contains(&AuthorizedView {
                    claim,
                    package_system: package_system.clone(),
                    view: PublisherView::Slot {
                        slot: (*slot).clone(),
                    },
                })
        })
        .map(|(slot, _)| slot)
        .min()
        .map(|slot| PublisherView::Slot { slot: slot.clone() })
}

/// The subject an observe view exposes for a claim, per the contract.
pub fn observe_subject(claim: &Claim) -> Option<&WorkspacePath> {
    match claim {
        Claim::PackageIdentity { project_root, .. } => Some(project_root),
        Claim::WorkspaceMembership { member_root, .. } => Some(member_root),
        Claim::PackageDependency { source_root, .. } => Some(source_root),
    }
}

/// Drops observe rows whose exposed subject is outside the accepted views.
/// This is the observe-only narrowing; other claim queries are authorized by
/// producer view instead.
pub fn retain_observe_subjects(
    rows: &mut Vec<ClaimRow>,
    subjects: &HashSet<ProjectRootId>,
) {
    rows.retain(|row| {
        observe_subject(&row.claim)
            .and_then(|path| {
                ProjectRootId::try_from(path.as_str().to_owned()).ok()
            })
            .is_some_and(|root| subjects.contains(&root))
    });
}

/// Filters, authorizes, sorts and renders raw claim rows for a query.
///
/// `raw` is expected to contain only claims that are visible at the start of
/// the requesting stage. Current-batch publications are held by [`ClaimView`]
/// and must be filtered by the host before calling this function; mixing them
/// in leaks stage-local rows into a claim response.
pub fn claim_pipeline(
    mut raw: Vec<RawClaimRow>,
    bindings: &BTreeMap<String, String>,
    auth: &ClaimQueryAuthorization,
    querying_activation: &str,
    scope: &ClaimScope,
) -> Vec<ClaimRow> {
    coalesce_raw_claims(&mut raw);
    let mut rows = Vec::new();
    for row in raw {
        let kind = claim_kind_of(&row.claim);
        if !auth.declared_claims.contains(&kind) {
            continue;
        }
        let package_system = row.claim.package_system();
        let view = match scope {
            ClaimScope::SelfView {} => (row.publisher_activation
                == querying_activation
                && auth.authorized_views.contains(&AuthorizedView {
                    claim: kind,
                    package_system: package_system.clone(),
                    view: PublisherView::SelfView {},
                }))
            .then_some(PublisherView::SelfView {}),
            ClaimScope::Slot { slot } => (bindings.get(slot)
                == Some(&row.publisher_activation)
                && auth.authorized_views.contains(&AuthorizedView {
                    claim: kind,
                    package_system: package_system.clone(),
                    view: PublisherView::Slot { slot: slot.clone() },
                }))
            .then_some(PublisherView::Slot { slot: slot.clone() }),
            ClaimScope::All {} => render_all_view(
                bindings,
                &auth.authorized_views,
                kind,
                package_system,
                &row.publisher_activation,
                querying_activation,
            ),
        };
        if let Some(view) = view {
            rows.push(ClaimRow {
                publisher: ClaimPublisher {
                    view,
                    root: row.publisher_root,
                },
                claim: row.claim,
            });
        }
    }
    sort_claim_rows(&mut rows);
    rows
}

/// Runs the claim pipeline for an observe response and then removes rows
/// whose exposed subject is outside the activation's observation subjects.
///
/// Observe callers must use this entry point rather than [`claim_pipeline`] so
/// a denied root cannot be counted or paged into inspection output.
pub fn observe_claim_pipeline(
    raw: Vec<RawClaimRow>,
    bindings: &BTreeMap<String, String>,
    auth: &ClaimQueryAuthorization,
    querying_activation: &str,
    scope: &ClaimScope,
) -> Vec<ClaimRow> {
    let mut rows =
        claim_pipeline(raw, bindings, auth, querying_activation, scope);
    retain_observe_subjects(&mut rows, &auth.observation_subjects);
    rows
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimView {
    pub scope: ClaimScope,
    pub stage_start_committed: HashSet<String>,
    pub current_batch: HashSet<String>,
}

impl ClaimView {
    pub fn visible_ids(&self, authorized: &HashSet<String>) -> Vec<String> {
        let mut out: Vec<String> = authorized
            .iter()
            .filter(|id| self.stage_start_committed.contains(*id))
            .cloned()
            .collect();
        out.sort();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paging_h24() {
        let p = pack_page_by_size(&[60, 60, 30], 10, 100, 0);
        assert_eq!((p.count, p.next, p.error.is_none()), (1, true, true));
        let p = pack_page_by_size(&[60, 40], 10, 100, 0);
        assert_eq!((p.count, p.next), (2, false));
        let p = pack_page_by_size(&[50], 10, 40, 0);
        assert_eq!((p.count, p.next), (0, false));
        assert!(p.error.is_some());
        let p = pack_page_by_size(&[10, 10], 1, 100, 0);
        assert_eq!((p.count, p.next), (1, true));
    }

    #[test]
    fn cursor_validation() {
        let binding = CursorBinding::for_request(
            "a1",
            QueryStage::Resolution,
            Version::new(0, 1, 0),
            None,
            "s1",
            "g",
            "q1",
            10,
            3,
        );
        let state = CursorState {
            cursor: Cursor::new(vec![1]),
            binding: binding.clone(),
        };
        let presented = PresentedCursor {
            state: state.clone(),
            expected: binding.clone(),
        };
        assert!(presented.is_valid());
        let mut changed = binding.clone();
        changed.snapshot = "s2".to_owned();
        assert!(
            !PresentedCursor {
                state,
                expected: changed
            }
            .is_valid()
        );
    }
}

#[cfg(test)]
mod observe_subject_tests {
    use super::*;

    #[test]
    fn observe_rows_are_narrowed_to_subjects() {
        let allowed =
            ProjectRootId::try_from("apps/visible".to_owned()).unwrap();
        let denied = ProjectRootId::try_from("apps/denied".to_owned()).unwrap();
        let claim = |root: &str| Claim::PackageIdentity {
            package_system: PackageSystem::Core(
                crate::package_system::PackageSystemCore::Cargo,
            ),
            name: "pkg".into(),
            project_root: WorkspacePath::parse(root).unwrap(),
            version: None,
        };
        let row = |root: &str| ClaimRow {
            publisher: ClaimPublisher {
                view: PublisherView::SelfView {},
                root: ProjectRootId::try_from(".".to_owned()).unwrap(),
            },
            claim: claim(root),
        };
        let mut rows = vec![row("apps/visible"), row("apps/denied")];
        let mut subjects = HashSet::new();
        subjects.insert(allowed);
        subjects.insert(denied);
        retain_observe_subjects(&mut rows, &subjects);
        assert_eq!(rows.len(), 2);
        subjects.remove(
            &ProjectRootId::try_from("apps/denied".to_owned()).unwrap(),
        );
        retain_observe_subjects(&mut rows, &subjects);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            observe_subject(&rows[0].claim).unwrap().as_str(),
            "apps/visible"
        );
    }

    #[test]
    fn observe_pipeline_filters_before_returning_rows() {
        let claim = |root: &str| Claim::PackageIdentity {
            package_system: PackageSystem::Core(
                crate::package_system::PackageSystemCore::Cargo,
            ),
            name: "pkg".into(),
            project_root: WorkspacePath::parse(root).unwrap(),
            version: None,
        };
        let row = |root: &str| RawClaimRow {
            publisher_activation: "act".into(),
            publisher_root: ProjectRootId::try_from(".".to_owned()).unwrap(),
            claim: claim(root),
        };
        let mut auth = ClaimQueryAuthorization::default();
        auth.declared_claims
            .insert(crate::claim::ClaimKind::PackageIdentity);
        auth.authorized_views.insert(AuthorizedView {
            claim: crate::claim::ClaimKind::PackageIdentity,
            package_system: PackageSystem::Core(
                crate::package_system::PackageSystemCore::Cargo,
            ),
            view: PublisherView::SelfView {},
        });
        auth.observation_subjects.insert(
            ProjectRootId::try_from("apps/visible".to_owned()).unwrap(),
        );

        let rows = observe_claim_pipeline(
            vec![row("apps/visible"), row("apps/denied")],
            &BTreeMap::new(),
            &auth,
            "act",
            &ClaimScope::SelfView {},
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(
            observe_subject(&rows[0].claim).unwrap().as_str(),
            "apps/visible"
        );
    }
}
