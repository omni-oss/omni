//! Typed host errors.
//!
//! These are internal scheduling/load errors. P08 maps them into the shared
//! diagnostic envelope with activation, hook and root provenance, so they do
//! not carry `omni_diagnostic` codes in P06.
//!
//! There are three layers:
//!
//! - [`ActivationError`] covers the static graph: identity, bindings, grants,
//!   ownership and cycles. Every variant is a load error raised before a hook
//!   runs.
//! - [`StageError`] covers scheduling, invocation, output validation, coverage,
//!   prior contributions and cancellation. A stage error commits nothing.
//! - [`HostError`] is the outer union callers see.

use omni_plugin::{
    LimitExceededDetail, LimitId, NegotiationError, OutputError,
    ProjectDiscoveryError, ProjectRootId, QueryError,
};

use crate::activation::ActivationError;

omni_codes::prefixes!("plugin_host");

/// A failure while scheduling or validating one stage.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StageError {
    #[error("activation `{activation}` failed in {hook}: {source}")]
    Handler {
        activation: String,
        hook: &'static str,
        #[source]
        source: ProjectDiscoveryError,
    },
    #[error(
        "activation `{activation}` returned invalid {hook} output: {message}"
    )]
    InvalidOutput {
        activation: String,
        hook: &'static str,
        message: String,
    },
    #[error(
        "activation `{activation}` returned invalid {hook} output: {source}"
    )]
    Output {
        activation: String,
        hook: &'static str,
        #[source]
        source: OutputError,
    },
    #[error(
        "activation `{activation}` returned an invalid contribution: {message}"
    )]
    InvalidContribution { activation: String, message: String },
    #[error("activation `{activation}` returned an invalid notice: {message}")]
    InvalidNotice { activation: String, message: String },
    #[error("activation `{activation}` claim query failed: {source}")]
    Query {
        activation: String,
        #[source]
        source: QueryError,
    },
    #[error(
        "bound producer `{producer}` for slot `{slot}` at root `{root}` has an invalid prior contribution: {message}"
    )]
    InvalidPriorContribution {
        slot: String,
        producer: String,
        root: ProjectRootId,
        message: String,
    },
    #[error(
        "root `{root}` is assigned more than once to activation `{activation}`"
    )]
    DuplicateAssignment {
        activation: String,
        root: ProjectRootId,
    },
    #[error(
        "activation `{activation}` was assigned a root for an unsupported stage"
    )]
    UnsupportedStage { activation: String },
    #[error("activation `{activation}` has no handler for stage `{stage}`")]
    MissingHandler {
        activation: String,
        stage: &'static str,
    },
    #[error("the stage was cancelled")]
    Cancelled,
    #[error("batch `{batch}` exceeded its deadline")]
    Timeout { batch: String },
    #[error("activation `{activation}` trapped in {hook}: {message}")]
    Trap {
        activation: String,
        hook: &'static str,
        message: String,
    },
    #[error(
        "limit `{}` was exceeded: configured {}, observed {} {:?}",
        detail.limit,
        detail.configured,
        detail.observed,
        detail.unit
    )]
    LimitExceeded {
        detail: LimitExceededDetail,
        /// Only an attributable aggregate transport overflow may split.
        split_eligible: bool,
        /// Present when one assigned root owns the failure.
        root: Option<ProjectRootId>,
    },
    #[error("the command attempt budget is exhausted")]
    AttemptsExhausted,
    #[error(
        "{scope} budget exhausted{}: configured {configured}, observed {observed}",
        activation.as_deref().map(|id| format!(" for activation `{id}`")).unwrap_or_default()
    )]
    BudgetExhausted {
        scope: &'static str,
        activation: Option<String>,
        configured: u64,
        observed: u64,
    },
    #[error("missing limit `{limit}`")]
    MissingLimit { limit: LimitId },
    #[error("observe must not write state")]
    ObserveStateWrite,
    #[error(
        "resolution-only activation `{activation}` cannot be scheduled for inference"
    )]
    ResolutionOnlyInference { activation: String },
    #[error("activation `{activation}` is not in the activation graph")]
    UnknownActivation { activation: String },
    #[error("activation `{activation}` does not declare `{hook}`")]
    HookNotDeclared {
        activation: String,
        hook: &'static str,
    },
    #[error("invalid stage participation: {message}")]
    InvalidParticipation { message: String },
    #[error("the producer-contribution view is invalid: {message}")]
    InvalidPriorView { message: String },
}

impl StageError {
    /// Whether §8.1 permits a deterministic batch split for this failure.
    pub fn is_split_eligible(&self) -> bool {
        matches!(
            self,
            Self::LimitExceeded {
                split_eligible: true,
                ..
            }
        )
    }

    /// A split is never allowed for cancellation, deadlines, traps or guest
    /// errors.
    pub fn permits_retry(&self) -> bool {
        self.is_split_eligible()
    }
}

/// The outer host error.
#[derive(Debug, thiserror::Error)]
pub enum HostError {
    #[error(transparent)]
    Activation(#[from] ActivationError),
    #[error(transparent)]
    Negotiation(#[from] NegotiationError),
    #[error(transparent)]
    HookSet(#[from] crate::negotiation::HookSetError),
    #[error(transparent)]
    Stage(#[from] StageError),
    #[error(transparent)]
    Query(#[from] QueryError),
}
