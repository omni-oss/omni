//! `omni_plugin_host`: the scheduler and enforcement layer for RFC 0024
//! `project_discovery`.
//!
//! The crate accepts a [`HostRegistry`] supplied by the composition root. It
//! imports no concrete builtins and no runtime engine. It owns:
//!
//! - the static activation graph and producer bindings;
//! - joint negotiation and hook-set validation;
//! - frozen stage-start snapshots, bounded batches, cancellation and atomic
//!   stage commits;
//! - §6.1 dispositions, dependency-ordered inference and prior contributions;
//! - claim/query authorization, filtering and cursor paging;
//! - command and per-plugin budgets, including split recovery.
//!
//! P04.2-P04.5 lowering, apply, defaults and activation composition live here;
//! P07/P08 provide cache storage and pass wiring.

#![allow(clippy::result_large_err)]

mod build;

pub mod activation;
pub mod apply;
pub mod budget;
pub mod claims;
pub mod composition;
pub mod defaults;
pub mod dispositions;
pub mod error;
pub mod external;
pub mod host;
pub mod identity;
pub mod impact;
pub mod inference_cache;
pub mod lowering;
pub mod negotiation;
pub mod registry;
pub mod services;
pub mod snapshot;

pub use activation::{
    Activation, ActivationError, ActivationGraph, ActivationRegistration,
    ProducerBinding, build_activation_graph,
};
pub use apply::{
    ApplyError, ApplyReport, ApplySelection, ApplySkipReason, SkippedApply,
    apply_files,
};
pub use budget::{BatchConfig, BudgetConfig, BudgetLedger, bounded_batches};
pub use claims::{
    ClaimStage, add_row_subjects, build_authorization, parse_claim_query,
    parse_claim_query_request,
};
pub use composition::{
    ActivatedProject, COMPOSED_CONTRIBUTOR, CompositionError,
    compose_activations, compose_project, filter_activations,
    resolve_root_dependencies, resolve_root_dependencies_with_origins,
    surviving_roots, surviving_roots_from_composed, validate_allowlist,
};
pub use defaults::{
    ActivationDefaults, DefaultsError, DefaultsGlobs,
    apply_activation_defaults, parse_defaults,
};
pub use dispositions::Dispositions;
pub use error::{HostError, StageError};
pub use external::{
    ExternalPluginLoadError, ExternalPluginRegistration,
    ExternalPluginRegistrationSource,
};
pub use host::{
    AssignedRoot, Assignments, FilterStageOutcome, Host, HostConfig,
    HostMetrics, InferenceOutcomeCounts, InferenceStageOutcome,
    ObserveStageOutcome, PublishToken, ResolutionStageOutcome,
    discovery_host_config, materialize_prior_contributions,
    resolve_budget_config,
};
pub use identity::{
    ArtifactIdentity, CLAIM_COMPATIBILITY_VERSION, GrantIdentity,
    HOOK_SCHEMA_VERSION, HookIdentityInputs, HostIdentityInputs,
    INFERENCE_CACHE_FORMAT_VERSION, INFERENCE_HOST_IMPL_VERSION,
    InferenceCacheIdentity, ProducerContributionIdentity, SlotGrantIdentity,
    grant_identity, host_build_id, host_build_identity_available,
    producer_contribution_identity,
};
pub use impact::{ImpactError, ImpactQuery, ImpactRelation};
pub use inference_cache::{
    CacheWarning, CachedHook, CachedOutcome, EvidenceRecord,
    EvidenceValidation, InferenceInputs, InferenceRecord, InferenceRuntime,
    InputValidationError, ObservationRecord, PathEvidenceRecord,
    UnavailableInferenceInputs,
};
pub use lowering::{
    ActivationContribution, ComposedContribution, ContributionLowering,
    LoweredActivation, LoweringError, PluginFieldOverride, lower_activation,
    qualify_task,
};
pub use negotiation::{
    HookSetError, NegotiationOutcome, negotiate_graph, validate_hook_sets,
};
pub use registry::HostRegistry;
pub use services::{
    EmptyIndex, NarrowedCatalog, NarrowedFinalProjects, StaticCatalog,
    StaticFinalProjects, UnavailableInputs,
};
pub use snapshot::{
    CommittedGraph, CommittedState, PendingCommit, StageSnapshot, StoredClaim,
    StoredNotice,
};
