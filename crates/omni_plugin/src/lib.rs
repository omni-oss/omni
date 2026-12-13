//! Runtime-neutral `project_discovery` contract types.
//!
//! This crate defines the values native handlers return, the host services they
//! call, the errors they raise, typed registration and joint negotiation. It has
//! no Wasm/JS engine dependency and does not run anything.

#![allow(clippy::result_large_err)]

pub mod claim;
pub mod command;
pub mod contract;
pub mod contribution;
pub mod error;
pub mod hook;
pub mod json;
pub mod limits;
pub mod negotiation;
pub mod notice;
pub mod package_system;
pub mod path;
pub mod query;
pub mod registry;
pub mod services;
pub mod state;
pub mod strict;
#[doc(hidden)]
pub mod test_support;

pub use claim::{
    Claim, ClaimError, ClaimKind, ClaimPackageSystemError, ClaimSortKey,
    DependencyResolution, RequestedDependency, SourceDescriptor,
    validate_claim_owner_set, validate_claim_package_system,
};
pub use command::{Command, CommandError, Operand};
pub use contribution::{
    CacheContribution, CacheKeyContribution, CacheOutputContribution,
    ContributionValidationError, EnvVars, Globs, OutputLogsContribution,
    ProjectContribution, RetryContribution, RootRef, TaskContribution, TaskRef,
};
pub use error::{
    ErrorDetail, ErrorKind, ErrorValidation, ProjectDiscoveryError,
    TransportFailure,
};
pub use hook::{
    CandidateDisposition, CandidateRoot, DependencyHandle, Envelope,
    FilterCandidatesRequest, FilterCandidatesResponse, FilterCandidatesResult,
    HookError, HookResponse, InferProjectsRequest, InferProjectsResponse,
    InferProjectsResult, InferenceOutcome, InferenceRoot, InputScope,
    InspectionEntry, InspectionValue, ModuleId, ObserveRequest,
    ObserveResponse, OnWorkspaceRequest, OnWorkspaceResult, OutputError,
    ProducerContribution, ResolutionRoot, ResolveDependenciesRequest,
    ResolveDependenciesResponse, ResolveDependenciesResult,
    validate_envelope_state, validate_root_coverage,
};
pub use json::StrictJson;
pub use limits::{
    HostConfigError, HostConfigReason, InvalidLimit, LimitExceededDetail,
    LimitId, LimitProblem, LimitScope, LimitUnit, LimitViolation, Limits,
    MissingLimit,
};
pub use negotiation::{
    ActivationRequirement, BindingRequirement, EnvelopeSupport, FeatureSet,
    HostSupport, ModuleRequirement, NegotiatedActivation, NegotiatedModule,
    NegotiatedSession, NegotiationError, NegotiationRequest, SkipReason,
    SkippedModule, SlotRequirement, negotiate,
};
pub use notice::{Notice, NoticeError, NoticeSeverity};
pub use package_system::{
    ExtensionPackageSystem, NotExtensionPackageSystem, PackageSystem,
    PackageSystemCore,
};
pub use path::{
    DeclaredRelativePath, FinalTaskKey, InputPath, InputRoot, LocalTaskName,
    PathError, PathErrorKind, PathPattern, ProjectRootId, WorkspacePath,
};
pub use query::{
    AuthorizedView, CatalogQueryRequest, CatalogQueryResponse, CatalogRoot,
    ClaimPage, ClaimPublisher, ClaimQuery, ClaimQueryAuthorization,
    ClaimQueryContext, ClaimQueryRequest, ClaimQueryResponse, ClaimRow,
    ClaimScope, ClaimView, Cursor, CursorBinding, CursorState,
    DependencyResolutionKind, ExplicitProjectKind, InferenceMode,
    PackageDependencySelector, PackageIdentitySelector, PackedPage, Page,
    PageQuery, PresentedCursor, PublisherView, QueryError, QueryErrorKind,
    QueryStage, RawClaimRow, ResolutionSelector, WorkspaceMembershipSelector,
    claim_pipeline, classify_catalog_query, classify_claim_query,
    classify_claim_request, classify_observe_subject,
    coalesce_exact_duplicates, coalesce_raw_claims, observe_claim_pipeline,
    observe_subject, pack_page_by_size, render_all_view,
    retain_observe_subjects, sort_claim_rows,
};
pub use registry::{
    FilterCandidatesHandler, InferProjectsHandler, ModuleRegistry,
    ObserveHandler, OnWorkspaceHandler, ProjectDiscoveryHandlers,
    RegisteredProjectDiscovery, RegistryError, ResolveDependenciesHandler,
};
pub use services::{
    Budget, BudgetError, Cancellation, CandidateContext, CatalogQueries,
    ClaimQueries, ExistsRequest, FinalCache, FinalCacheKey, FinalCacheOutput,
    FinalEnv, FinalGlobs, FinalOutputLogs, FinalProject, FinalProjectPage,
    FinalProjectQueries, FinalProjectQueryRequest, FinalProjectQueryResponse,
    FinalRetry, FinalTask, FinalTaskDependency, IndexEntry, IndexKind,
    IndexView, InferenceContext, ListObservation, ListRequest, NeverCancelled,
    ObservationContext, OwnedPluginServices, ReadClassification, ReadKind,
    ReadObservation, ReadRequest, ResolutionContext, Revalidation,
    RootStateMirror, TrackedInputs, TrackedObservation, WorkspaceContext,
    classify_read, revalidate,
};
pub use state::{StateSnapshot, StateUpdate, StateValue};
pub use strict::{DecodeError, DecodeReason, StrictObject, decode_strict};
