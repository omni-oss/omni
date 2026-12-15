//! The host scheduler and stage engine.
//!
//! A [`Host`] owns the static graph, the negotiated session, committed state and
//! the pass state. Stages freeze a stage-start snapshot, validate every
//! invocation, and commit atomically. No stage sees another stage's pending
//! writes.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;

use futures::StreamExt;
use futures::future::Either;
use omni_plugin::{
    Cancellation, CandidateContext, CandidateDisposition, CandidateRoot, Claim,
    ClaimQueryAuthorization, Envelope, EnvelopeSupport, FeatureSet,
    HostSupport, InferProjectsRequest, InferProjectsResult, InferenceContext,
    InferenceOutcome, InferenceRoot, InputPath, InputScope, ModuleId,
    ObservationContext, ObserveRequest, OnWorkspaceRequest, OnWorkspaceResult,
    OutputError, OwnedPluginServices, ProjectContribution, ProjectRootId,
    QueryStage, ResolutionContext, ResolveDependenciesRequest,
    WorkspaceContext, WorkspacePath, validate_claim_owner_set,
    validate_claim_package_system, validate_root_coverage,
};
use omni_plugin_configurations::PluginHook;

use crate::activation::{Activation, ActivationGraph};
use crate::claims::{ClaimStage, add_row_subjects, build_authorization};
use crate::dispositions::Dispositions;
use crate::error::{HostError, StageError};
use crate::identity::grant_identity;
use crate::inference_cache::{
    CachedHook, CachedOutcome, EvidenceValidation, InferenceRecord,
    InputValidationError,
};
use crate::negotiation::{negotiate_graph, validate_hook_sets};
use crate::registry::HostRegistry;
use crate::services::{
    EmptyIndex, NarrowedCatalog, NarrowedFinalProjects, StaticCatalog,
    StaticFinalProjects, UnavailableInputs,
};
use crate::snapshot::{
    CommittedGraph, PendingCommit, StoredClaim, StoredNotice, validate_claim,
    validate_notices,
};

/// Static host configuration supplied by the composition root.
#[derive(Debug, Clone)]
pub struct HostConfig {
    pub support: omni_plugin::HostSupport,
    pub batches: BatchConfig,
    /// Identity inputs supplied by the composition root (permissions, input
    /// policy and service snapshots). Absent permissions disable caching.
    pub identity: crate::identity::HostIdentityInputs,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            support: omni_plugin::HostSupport {
                envelopes: Vec::new(),
                feature_sets: Vec::new(),
                modules: BTreeMap::new(),
            },
            batches: BatchConfig::default(),
            identity: crate::identity::HostIdentityInputs::default(),
        }
    }
}

/// The protocol-wide host configuration.
pub fn discovery_host_config() -> HostConfig {
    HostConfig {
        support: HostSupport {
            envelopes: vec![EnvelopeSupport {
                envelope: omni_plugin::contract::envelope_version(),
                discovery_apis: vec![
                    omni_plugin::contract::module_api_version(),
                ],
            }],
            feature_sets: vec![FeatureSet(Vec::new())],
            modules: BTreeMap::from([(
                omni_plugin::contract::PROJECT_DISCOVERY_MODULE.into(),
                vec![omni_plugin::contract::module_api_version()],
            )]),
        },
        batches: BatchConfig::default(),
        identity: crate::identity::HostIdentityInputs::default(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchConfig {
    pub max_roots: usize,
    pub max_concurrency: usize,
}

impl Default for BatchConfig {
    fn default() -> Self {
        Self {
            max_roots: 64,
            max_concurrency: 4,
        }
    }
}

fn bounded_batches(
    roots: Vec<ProjectRootId>,
    config: &BatchConfig,
) -> Vec<Vec<ProjectRootId>> {
    let max_roots = config.max_roots.max(1);
    roots
        .chunks(max_roots)
        .map(<[ProjectRootId]>::to_vec)
        .collect()
}

/// A root assigned to one activation in one stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssignedRoot {
    pub root: ProjectRootId,
    pub markers: Vec<WorkspacePath>,
}

/// Per-activation stage assignments.
pub type Assignments = BTreeMap<String, Vec<AssignedRoot>>;

/// Per-`(activation, root)` inference-cache outcomes for inspection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InferenceOutcomeCounts {
    pub hits: u64,
    pub misses: u64,
}

/// Counters used to prove that a no-plugin pass does nothing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HostMetrics {
    pub graph_builds: u64,
    pub negotiations: u64,
    pub dispatches: u64,
    /// Inference-cache consultations (one per `cached_records` call).
    pub inference_lookups: u64,
    /// Candidates that passed evidence validation and were applied. Counted per
    /// candidate, so a lookup can contribute more than one outcome.
    pub inference_hits: u64,
    /// Candidates that failed validation, plus lookups that returned no usable
    /// candidate. Counted per candidate, not per lookup.
    pub inference_misses: u64,
}

/// A stage outcome carrying the dispositions it produced.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FilterStageOutcome {
    pub declined: BTreeMap<String, BTreeSet<ProjectRootId>>,
    pub notice_count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InferenceStageOutcome {
    pub accepted: BTreeMap<String, BTreeSet<ProjectRootId>>,
    pub declined: BTreeMap<String, BTreeSet<ProjectRootId>>,
    pub notice_count: usize,
    pub claim_count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolutionStageOutcome {
    pub resolved: BTreeMap<ProjectRootId, BTreeSet<ProjectRootId>>,
    pub notice_count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ObserveStageOutcome {
    pub notice_count: usize,
    pub inspection_count: usize,
}

/// A pass-local publication authorization.
///
/// `accept_pass` drains the provisional records into the token; `publish`
/// accepts only the token minted by this host generation. It still relies on
/// the composition root calling `accept_pass` only after final input
/// revalidation (P08.4): the token proves commit-point intent, not that the
/// filesystem did not change.
#[derive(Debug)]
pub struct PublishToken {
    host_id: u64,
    generation: u64,
    records: Vec<crate::inference_cache::InferenceRecord>,
}

static NEXT_HOST_ID: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

fn next_host_id() -> u64 {
    NEXT_HOST_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// The scheduler.
/// Maximum number of roots decoded from an inference cache lookup session
/// before validating and committing them, bounding peak memory retained before
/// cache-hit validation.
const LOOKUP_CHUNK_SIZE: usize = 64;
/// Maximum aggregate candidate-body bytes retained per lookup chunk before
/// validating and releasing them.
const LOOKUP_CHUNK_MAX_BYTES: u64 = 16 * 1024 * 1024;

pub struct Host {
    graph: ActivationGraph,
    negotiated: Option<omni_plugin::NegotiatedSession>,
    scheduled: BTreeSet<String>,
    config: HostConfig,
    committed: CommittedGraph,
    dispositions: Dispositions,
    cancellation: Arc<dyn Cancellation>,
    metrics: HostMetrics,
    catalog: StaticCatalog,
    final_projects: StaticFinalProjects,
    explicit_roots: BTreeSet<ProjectRootId>,
    inference_identities: BTreeMap<(String, ProjectRootId), String>,
    inference_outcomes:
        BTreeMap<(String, ProjectRootId), InferenceOutcomeCounts>,
    inference_ran: bool,
    inference: Option<crate::inference_cache::InferenceRuntime>,
    input_attribution: Option<Arc<dyn crate::inference_cache::InferenceInputs>>,
    tracked_inputs: Option<Arc<dyn omni_plugin::TrackedInputs>>,
    filter_extra_inputs: BTreeMap<(String, ProjectRootId), Vec<InputPath>>,
    provisional: Vec<crate::inference_cache::InferenceRecord>,
    cache_warnings: Vec<crate::inference_cache::CacheWarning>,
    publish_generation: u64,
    pass_accepted: bool,
    host_id: u64,
}

impl Drop for Host {
    /// Releases staged provisional bytes on every exit path. A published pass
    /// already released them (`publish_inference_cache` takes the count), so
    /// this releases nothing twice.
    fn drop(&mut self) {
        self.discard_inference_cache();
    }
}

impl Host {
    /// Start a pass.
    ///
    /// A registry with no enabled plugin returns an idle host without building a
    /// graph, negotiating or inspecting handlers.
    pub fn start(
        registry: &HostRegistry,
        config: HostConfig,
        cancellation: Arc<dyn Cancellation>,
    ) -> Result<Self, HostError> {
        let mut metrics = HostMetrics::default();
        let Some(graph) = registry.build_graph()? else {
            return Ok(Self {
                graph: ActivationGraph::empty(),
                negotiated: None,
                scheduled: BTreeSet::new(),
                config,
                committed: CommittedGraph::default(),
                dispositions: Dispositions::default(),
                cancellation,
                metrics,
                catalog: StaticCatalog::default(),
                final_projects: StaticFinalProjects::default(),
                explicit_roots: BTreeSet::new(),
                inference_identities: BTreeMap::new(),
                inference_outcomes: BTreeMap::new(),
                inference_ran: false,
                inference: None,
                input_attribution: None,
                tracked_inputs: None,
                filter_extra_inputs: BTreeMap::new(),
                provisional: Vec::new(),
                cache_warnings: Vec::new(),
                publish_generation: 0,
                pass_accepted: false,
                host_id: next_host_id(),
            });
        };
        metrics.graph_builds += 1;
        validate_hook_sets(&graph)?;
        let negotiation = negotiate_graph(&graph, &config.support)?;
        metrics.negotiations += 1;
        let scheduled: BTreeSet<String> =
            negotiation.scheduled.iter().cloned().collect();
        Ok(Self {
            graph,
            negotiated: Some(negotiation.session),
            scheduled,
            config,
            committed: CommittedGraph::default(),
            dispositions: Dispositions::default(),
            cancellation,
            metrics,
            catalog: StaticCatalog::default(),
            final_projects: StaticFinalProjects::default(),
            explicit_roots: BTreeSet::new(),
            inference_identities: BTreeMap::new(),
            inference_outcomes: BTreeMap::new(),
            inference_ran: false,
            inference: None,
            input_attribution: None,
            tracked_inputs: None,
            filter_extra_inputs: BTreeMap::new(),
            provisional: Vec::new(),
            cache_warnings: Vec::new(),
            publish_generation: 0,
            pass_accepted: false,
            host_id: next_host_id(),
        })
    }

    pub fn is_idle(&self) -> bool {
        self.graph.is_empty()
    }

    pub fn graph(&self) -> &ActivationGraph {
        &self.graph
    }

    pub fn metrics(&self) -> HostMetrics {
        self.metrics
    }

    pub fn committed(&self) -> &CommittedGraph {
        &self.committed
    }

    pub fn dispositions(&self) -> &Dispositions {
        &self.dispositions
    }

    pub fn set_catalog(&mut self, catalog: StaticCatalog) {
        self.catalog = catalog;
    }

    /// Explicit/discovered roots that survive independently of inference. P08
    /// supplies the explicit set; resolution-only roots are intersected with it.
    pub fn set_explicit_roots(&mut self, roots: BTreeSet<ProjectRootId>) {
        self.explicit_roots = roots;
    }

    pub fn set_final_projects(&mut self, projects: StaticFinalProjects) {
        self.final_projects = projects;
    }

    /// Supply the inference cache. Without it every hook runs live.
    pub fn with_inference(
        mut self,
        runtime: crate::inference_cache::InferenceRuntime,
    ) -> Self {
        self.inference = Some(runtime);
        self
    }

    /// Attribute hook reads to the dispatched activation/root batch even when
    /// no inference cache runtime is configured.
    pub fn with_input_attribution(
        mut self,
        inputs: Arc<dyn crate::inference_cache::InferenceInputs>,
    ) -> Self {
        self.input_attribution = Some(inputs);
        self
    }

    pub fn filter_extra_inputs(
        &self,
        activation: &str,
        root: &ProjectRootId,
    ) -> &[InputPath] {
        self.filter_extra_inputs
            .get(&(activation.to_owned(), root.clone()))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// End a successful pass and authorize cache publication.
    ///
    /// P08 produces the token only after final input revalidation. The token
    /// has no public constructor, so a caller cannot publish a provisional
    /// record from a rejected pass by accident.
    pub fn accept_pass(&mut self) -> PublishToken {
        self.publish_generation = self.publish_generation.wrapping_add(1);
        self.pass_accepted = true;
        PublishToken {
            host_id: self.host_id,
            generation: self.publish_generation,
            records: std::mem::take(&mut self.provisional),
        }
    }

    /// Publish provisional records. Failures become warnings and never fail an
    /// accepted discovery result.
    pub async fn publish_inference_cache(
        &mut self,
        token: PublishToken,
    ) -> Result<(), StageError> {
        if !self.pass_accepted
            || token.host_id != self.host_id
            || token.generation != self.publish_generation
        {
            return Err(StageError::InvalidParticipation {
                message: "stale or rejected pass publication token".into(),
            });
        }
        let Some(runtime) = self.inference.clone() else {
            return Ok(());
        };
        if !runtime.inputs.is_available()
            || !crate::identity::host_build_identity_available()
        {
            return Ok(());
        }
        let mut encoded = Vec::with_capacity(token.records.len());
        for record in token.records {
            if self.cancellation.is_cancelled() {
                return Err(StageError::Cancelled);
            }
            let body = match record.encode() {
                Ok(body) => body,
                Err(error) => {
                    self.cache_warn_at(
                        "plugin_host.inference_cache_write_failed",
                        format!("inference record encoding failed: {error}"),
                        &record.activation,
                        record.hook,
                        record.root.as_ref(),
                    );
                    continue;
                }
            };
            let header = record.header(&record.identity, &body);
            let evidence_paths: Vec<String> = record
                .evidence
                .paths
                .iter()
                .map(|path| path.path.clone())
                .collect();
            encoded.push((record, header, body, evidence_paths));
        }
        if encoded.is_empty() {
            return Ok(());
        }
        if runtime.cache.supports_batch_publish() {
            let requests: Vec<omni_cache::inference::PublishRequest<'_>> =
                encoded
                    .iter()
                    .map(|(record, header, body, evidence_paths)| {
                        omni_cache::inference::PublishRequest {
                            scope: &runtime.scope,
                            lookup_hash: &record.identity,
                            header,
                            body,
                            evidence_paths,
                        }
                    })
                    .collect();
            let cancellation = Arc::clone(&self.cancellation);
            let is_cancelled = move || cancellation.is_cancelled();
            match runtime
                .cache
                .publish_batch(&runtime.scope, &requests, Some(&is_cancelled))
                .await
            {
                Ok(()) => {}
                Err(omni_cache::inference::CacheIoError::Cancelled) => {
                    return Err(StageError::Cancelled);
                }
                Err(error) => {
                    let message =
                        format!("inference cache write failed: {error}");
                    for (record, _, _, _) in &encoded {
                        self.cache_warn_at(
                            "plugin_host.inference_cache_write_failed",
                            message.clone(),
                            &record.activation,
                            record.hook,
                            record.root.as_ref(),
                        );
                    }
                }
            }
        } else {
            for (record, header, body, evidence_paths) in &encoded {
                if self.cancellation.is_cancelled() {
                    return Err(StageError::Cancelled);
                }
                if let Err(error) = runtime
                    .cache
                    .publish(omni_cache::inference::PublishRequest {
                        scope: &runtime.scope,
                        lookup_hash: &record.identity,
                        header,
                        body,
                        evidence_paths,
                    })
                    .await
                {
                    self.cache_warn_at(
                        "plugin_host.inference_cache_write_failed",
                        format!("inference cache write failed: {error}"),
                        &record.activation,
                        record.hook,
                        record.root.as_ref(),
                    );
                }
            }
        }
        Ok(())
    }

    /// Drop every provisional record. Called on rejection or abandoned passes.
    pub fn discard_inference_cache(&mut self) {
        self.provisional.clear();
        self.cache_warnings.clear();
        self.pass_accepted = false;
        self.publish_generation = self.publish_generation.wrapping_add(1);
    }

    /// Supply the captured input service used by inference handlers.
    pub fn with_tracked_inputs(
        mut self,
        inputs: Arc<dyn omni_plugin::TrackedInputs>,
    ) -> Self {
        self.tracked_inputs = Some(inputs);
        self
    }

    fn input_attribution(
        &self,
    ) -> Option<Arc<dyn crate::inference_cache::InferenceInputs>> {
        self.inference
            .as_ref()
            .filter(|runtime| runtime.inputs.is_available())
            .map(|runtime| Arc::clone(&runtime.inputs))
            .or_else(|| self.input_attribution.clone())
    }

    pub fn cache_warnings(&self) -> &[crate::inference_cache::CacheWarning] {
        &self.cache_warnings
    }

    pub fn provisional_records(
        &self,
    ) -> &[crate::inference_cache::InferenceRecord] {
        &self.provisional
    }

    fn cache_warn_at(
        &mut self,
        code: &'static str,
        message: impl Into<String>,
        activation: &str,
        hook: CachedHook,
        root: Option<&ProjectRootId>,
    ) {
        self.push_cache_warning(crate::inference_cache::CacheWarning {
            code,
            message: message.into(),
            activation: Some(activation.to_owned()),
            hook: Some(hook.as_str()),
            root: root.cloned(),
        });
    }

    fn push_cache_warning(
        &mut self,
        warning: crate::inference_cache::CacheWarning,
    ) {
        self.cache_warnings.push(warning);
    }

    pub fn inference_identity(
        &self,
        activation: &str,
        root: &ProjectRootId,
    ) -> Option<&String> {
        self.inference_identities
            .get(&(activation.to_owned(), root.clone()))
    }

    pub fn negotiated(&self) -> Option<&omni_plugin::NegotiatedSession> {
        self.negotiated.as_ref()
    }

    pub fn inference_outcomes(
        &self,
    ) -> &BTreeMap<(String, ProjectRootId), InferenceOutcomeCounts> {
        &self.inference_outcomes
    }

    fn note_inference_outcome(
        &mut self,
        activation: &str,
        root: Option<&ProjectRootId>,
        hit: bool,
    ) {
        let Some(root) = root else {
            return;
        };
        let entry = self
            .inference_outcomes
            .entry((activation.to_owned(), root.clone()))
            .or_default();
        if hit {
            entry.hits = entry.hits.saturating_add(1);
        } else {
            entry.misses = entry.misses.saturating_add(1);
        }
    }

    /// Compose validated contributions for one root in resolved activation
    /// order. This is the P04.2 lowering input; P06 does not lower it.
    pub fn composed_contribution(
        &self,
        root: &ProjectRootId,
    ) -> crate::lowering::ComposedContribution {
        let root_contributions = self.committed.contributions.get(root);
        let mut contributions = Vec::new();
        for activation in self.graph.activation_list() {
            let mut contribution =
                root_contributions.and_then(|by_activation| {
                    by_activation.get(&activation.effective_id).cloned()
                });
            let resolved = self
                .committed
                .edges_by_activation
                .get(&(root.clone(), activation.effective_id.clone()));
            if contribution.is_none() && resolved.is_none() {
                continue;
            }
            let mut contribution = contribution.take().unwrap_or_default();
            if let Some(resolved) = resolved {
                let mut dependencies = match &contribution.dependencies {
                    config_utils::Presence::Value(Some(dependencies)) => {
                        dependencies.clone()
                    }
                    _ => Vec::new(),
                };
                for target in resolved {
                    let root_ref = omni_plugin::RootRef {
                        project_root: target.path().clone(),
                    };
                    if !dependencies.contains(&root_ref) {
                        dependencies.push(root_ref);
                    }
                }
                contribution.dependencies =
                    config_utils::Presence::Value(Some(dependencies));
            }
            contributions.push(crate::lowering::ActivationContribution {
                activation: activation.effective_id.clone(),
                canonical_name: activation.canonical_name.clone(),
                contribution,
            });
        }
        crate::lowering::ComposedContribution::new(root.clone(), contributions)
    }

    // ---------------------------------------------------------------- helpers

    fn check_scheduled(&self, activation: &Activation) -> bool {
        self.scheduled.contains(&activation.effective_id)
    }

    fn envelope(
        &mut self,
        activation: &Activation,
        hook: PluginHook,
        workspace_state: Option<omni_plugin::StateValue>,
    ) -> Envelope {
        let (protocol, api, features) = self
            .negotiated
            .as_ref()
            .map(|session| {
                (
                    session.envelope.clone(),
                    session.api.clone(),
                    session.features.clone(),
                )
            })
            .unwrap_or_else(|| {
                (
                    omni_plugin::contract::envelope_version(),
                    omni_plugin::contract::module_api_version(),
                    Vec::new(),
                )
            });
        self.metrics.dispatches += 1;
        Envelope {
            protocol,
            module: ModuleId {
                name: "project_discovery".into(),
                api,
            },
            hook,
            invocation_id: format!(
                "{}-{}-{}",
                activation.effective_id,
                hook_label(hook),
                self.metrics.dispatches
            ),
            options: activation.options.clone(),
            negotiated_features: features,
            workspace_state,
        }
    }

    fn check_assignments(
        activation: &str,
        roots: &[AssignedRoot],
    ) -> Result<(), StageError> {
        let mut seen = BTreeSet::new();
        for assigned in roots {
            if !seen.insert(&assigned.root) {
                return Err(StageError::DuplicateAssignment {
                    activation: activation.to_owned(),
                    root: assigned.root.clone(),
                });
            }
        }
        Ok(())
    }

    fn sorted_roots(mut roots: Vec<AssignedRoot>) -> Vec<AssignedRoot> {
        roots.sort_by(|a, b| a.root.cmp(&b.root));
        roots
    }

    // --------------------------------------------------------- on-workspace

    async fn run_on_workspace_stage_inner(
        &mut self,
    ) -> Result<usize, StageError> {
        if self.is_idle() {
            return Ok(0);
        }
        let participants: Vec<String> = self
            .graph
            .with_hook(PluginHook::OnWorkspace)
            .into_iter()
            .filter(|activation| self.check_scheduled(activation))
            .map(|activation| activation.effective_id.clone())
            .collect();
        if participants.len() > 1 {
            return Err(StageError::InvalidParticipation {
                message: "on-workspace is a singleton hook".into(),
            });
        }
        let Some(activation_id) = participants.into_iter().next() else {
            return Ok(0);
        };
        let activation = self
            .graph
            .get(&activation_id)
            .expect("participant exists")
            .clone();
        let stage = self.committed.snapshot();
        let runtime = self.inference.clone();
        let discovery = activation.module.discovery.clone();
        let scopes: Vec<omni_plugin::InputScope> = match &discovery {
            Some(discovery) => {
                let include = discovery
                    .inputs
                    .include
                    .iter()
                    .map(|pattern| {
                        omni_plugin::PathPattern::parse(pattern).map_err(
                            |error| StageError::InvalidParticipation {
                                message: format!(
                                    "invalid on-workspace include pattern `{pattern}`: {error}"
                                ),
                            },
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let exclude = discovery
                    .inputs
                    .exclude
                    .iter()
                    .map(|pattern| {
                        omni_plugin::PathPattern::parse(pattern).map_err(
                            |error| StageError::InvalidParticipation {
                                message: format!(
                                    "invalid on-workspace exclude pattern `{pattern}`: {error}"
                                ),
                            },
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                vec![omni_plugin::InputScope { include, exclude }]
            }
            None => Vec::new(),
        };
        let markers = match &discovery {
            Some(discovery) => discovery
                .markers
                .iter()
                .map(|marker| {
                    WorkspacePath::parse(marker).map_err(|error| {
                        StageError::InvalidParticipation {
                            message: format!(
                                "invalid on-workspace marker `{marker}`: {error}"
                            ),
                        }
                    })
                })
                .collect::<Result<Vec<_>, _>>()?,
            None => Vec::new(),
        };

        let identity = activation
            .artifact_identity
            .as_ref()
            .filter(|_| self.config.identity.cache_enabled())
            .map(|artifact| {
                crate::identity::HookIdentityInputs {
                    hook: CachedHook::OnWorkspace.as_str(),
                    activation: &activation.effective_id,
                    canonical_name: &activation.canonical_name,
                    artifact,
                    options: &activation.options,
                    protocol: self
                        .negotiated
                        .as_ref()
                        .map(|session| &session.envelope)
                        .unwrap_or(&omni_plugin::contract::envelope_version()),
                    api:
                        self.negotiated
                            .as_ref()
                            .map(|session| &session.api)
                            .unwrap_or(
                                &omni_plugin::contract::module_api_version(),
                            ),
                    features: self
                        .negotiated
                        .as_ref()
                        .map(|session| session.features.as_slice())
                        .unwrap_or(&[]),
                    identity: &self.config.identity,
                    grants: &grant_identity(&self.graph, &activation),
                    authorization: "",
                    claim_view: "",
                    producer_contributions: &[],
                    input_scopes: &scopes,
                    state: &stage.state.snapshot(&activation.effective_id),
                    target: None,
                    markers: &markers,
                    index_snapshot: None,
                    catalog_snapshot: None,
                }
                .fingerprint()
            });

        if let (Some(runtime), Some(identity)) = (&runtime, &identity) {
            for record in self
                .cached_records(
                    runtime,
                    identity,
                    CachedHook::OnWorkspace,
                    &activation.effective_id,
                    None,
                )
                .await?
            {
                if record.matches_hook(CachedHook::OnWorkspace) {
                    if !self
                        .validate_candidate(
                            runtime,
                            CachedHook::OnWorkspace,
                            &activation.effective_id,
                            None,
                            &record,
                        )
                        .await?
                    {
                        continue;
                    }
                    let result = on_workspace_result_from_record(&record);
                    match runtime
                        .inputs
                        .track_validated(
                            &activation.effective_id,
                            CachedHook::OnWorkspace,
                            None,
                            &record.evidence,
                        )
                        .await
                    {
                        Ok(()) => {
                            if self
                                .apply_on_workspace_result(
                                    &activation.effective_id,
                                    &result,
                                )
                                .is_ok()
                            {
                                self.metrics.inference_hits += 1;
                                return Ok(result.notices.len());
                            }
                        }
                        Err(InputValidationError::Cancelled) => {
                            return Err(StageError::Cancelled);
                        }
                        Err(_) => {
                            self.metrics.inference_misses += 1;
                        }
                    }
                }
            }
        }

        let envelope = self.envelope(
            &activation,
            PluginHook::OnWorkspace,
            stage.state.workspace.clone(),
        );
        let request = OnWorkspaceRequest {
            envelope,
            scopes,
            markers,
        };
        let state_snapshot = stage.state.snapshot(&activation.effective_id);
        let cancellation = self.cancellation.clone();
        let handler = activation
            .handlers
            .on_workspace
            .clone()
            .expect("declared hook has a handler");
        let result = {
            let context = WorkspaceContext {
                cancellation: cancellation.as_ref(),
                state: &state_snapshot,
                owned: Some(OwnedPluginServices {
                    cancellation: Some(Arc::clone(&cancellation)),
                    state: Some(Arc::new(state_snapshot.clone())),
                    ..Default::default()
                }),
            };
            cancellable(
                cancellation.as_ref(),
                handler.on_workspace(&context, request),
            )
            .await?
            .map_err(|error| StageError::Handler {
                activation: activation.effective_id.clone(),
                hook: "on-workspace",
                source: error,
            })?
        };
        let OnWorkspaceResult {
            workspace_state,
            notices: response_notices,
        } = result;
        validate_notices(&activation.effective_id, &response_notices)?;
        let notices = response_notices.len();
        let evidence = runtime.as_ref().map(|runtime| {
            runtime.inputs.evidence_for(
                &activation.effective_id,
                CachedHook::OnWorkspace,
                None,
            )
        });
        let record = identity.zip(evidence).map(|(identity, evidence)| {
            InferenceRecord {
                format: crate::inference_cache::INFERENCE_RECORD_FORMAT_VERSION,
                hook: CachedHook::OnWorkspace,
                activation: activation.effective_id.clone(),
                root: None,
                identity,
                outcome: CachedOutcome::OnWorkspace {},
                state: workspace_state.clone(),
                claims: Vec::new(),
                notices: response_notices.clone(),
                dependencies: Vec::new(),
                extra_inputs: Vec::new(),
                evidence,
            }
        });
        let mut pending = PendingCommit {
            workspace_state: Some(workspace_state),
            ..PendingCommit::default()
        };
        for notice in response_notices {
            pending.push_notice(StoredNotice {
                activation: activation.effective_id.clone(),
                stage: "on-workspace".into(),
                notice,
            });
        }
        pending.apply(&mut self.committed);
        if let Some(record) = record {
            self.cache_record(record)?;
        }
        Ok(notices)
    }

    fn apply_on_workspace_result(
        &mut self,
        activation: &str,
        result: &OnWorkspaceResult,
    ) -> Result<(), StageError> {
        validate_notices(activation, &result.notices)?;
        let mut pending = PendingCommit {
            workspace_state: Some(result.workspace_state.clone()),
            ..PendingCommit::default()
        };
        for notice in &result.notices {
            pending.push_notice(StoredNotice {
                activation: activation.to_owned(),
                stage: "on-workspace".into(),
                notice: notice.clone(),
            });
        }
        pending.apply(&mut self.committed);
        Ok(())
    }

    // --------------------------------------------------------------- filter

    async fn run_filter_stage_inner(
        &mut self,
        assignments: &Assignments,
    ) -> Result<FilterStageOutcome, StageError> {
        if self.is_idle() {
            return Ok(FilterStageOutcome::default());
        }
        let assignments = &normalize_assignments(assignments);
        let stage = self.committed.snapshot();
        let mut state = FilterStageState::default();
        let runtime = self.inference.clone();
        let mut identities: BTreeMap<(String, ProjectRootId), String> =
            BTreeMap::new();

        let participants: Vec<Activation> = self
            .graph
            .with_hook(PluginHook::FilterCandidates)
            .into_iter()
            .cloned()
            .collect();
        for activation in &participants {
            if !self.check_scheduled(activation) {
                continue;
            }
            let Some(roots) = assignments.get(&activation.effective_id) else {
                continue;
            };
            let roots = Self::sorted_roots(roots.clone());
            Self::check_assignments(&activation.effective_id, &roots)?;
            if roots.is_empty() {
                continue;
            }
            let state_snapshot = stage.state.snapshot(&activation.effective_id);
            let handler = activation
                .handlers
                .filter_candidates
                .clone()
                .expect("declared hook has a handler");
            let grant_identity = grant_identity(&self.graph, activation);
            let input_scopes = activation_input_scopes(activation).ok();
            let mut root_identities: Vec<Option<String>> =
                Vec::with_capacity(roots.len());
            for root in &roots {
                let identity = match (
                    &activation.artifact_identity,
                    &input_scopes,
                ) {
                    (Some(artifact), Some(scopes))
                        if self.config.identity.cache_enabled() =>
                    {
                        Some(
                            crate::identity::HookIdentityInputs {
                                hook: CachedHook::FilterCandidates.as_str(),
                                activation: &activation.effective_id,
                                canonical_name: &activation.canonical_name,
                                artifact,
                                options: &activation.options,
                                protocol: self
                                    .negotiated
                                    .as_ref()
                                    .map(|session| &session.envelope)
                                    .unwrap_or(&omni_plugin::contract::envelope_version()),
                                api: self
                                    .negotiated
                                    .as_ref()
                                    .map(|session| &session.api)
                                    .unwrap_or(&omni_plugin::contract::module_api_version()),
                                features: self
                                    .negotiated
                                    .as_ref()
                                    .map(|session| session.features.as_slice())
                                    .unwrap_or(&[]),
                                identity: &self.config.identity,
                                grants: &grant_identity,
                                authorization: "",
                                claim_view: "",
                                producer_contributions: &[],
                                input_scopes: scopes,
                                state: &state_snapshot,
                                target: Some(&root.root),
                                markers: &root.markers,
                                index_snapshot: Some(
                                    crate::services::EmptyIndex::fingerprint(),
                                ),
                                catalog_snapshot: None,
                            }
                            .fingerprint(),
                        )
                    }
                    _ => None,
                };
                if let Some(identity) = &identity {
                    identities.insert(
                        (activation.effective_id.clone(), root.root.clone()),
                        identity.clone(),
                    );
                }
                root_identities.push(identity);
            }
            let mut live_roots = Vec::new();
            if let Some(runtime) = &runtime {
                let mut session =
                    runtime.cache.begin_lookup_session(&runtime.scope).await;
                let mut offset = 0usize;
                while offset < roots.len() {
                    let end = (offset + LOOKUP_CHUNK_SIZE).min(roots.len());
                    let root_chunk = &roots[offset..end];
                    let identity_chunk = &root_identities[offset..end];
                    let mut chunk_records = self
                        .cached_records_chunk(
                            runtime,
                            session.as_mut(),
                            identity_chunk,
                            CachedHook::FilterCandidates,
                            &activation.effective_id,
                            root_chunk,
                        )
                        .await?;
                    let consumed = chunk_records.len();
                    for (root, (identity, records)) in
                        root_chunk[..consumed].iter().zip(
                            identity_chunk[..consumed]
                                .iter()
                                .zip(chunk_records.drain(..)),
                        )
                    {
                        let mut hit = false;
                        if identity.is_some() {
                            for record in records {
                                if !self
                                    .validate_candidate(
                                        runtime,
                                        CachedHook::FilterCandidates,
                                        &activation.effective_id,
                                        Some(&root.root),
                                        &record,
                                    )
                                    .await?
                                {
                                    continue;
                                }
                                let result = filter_result_from_record(
                                    &root.root, &record,
                                );
                                if let Ok(validated) = state.validate_result(
                                    &activation.effective_id,
                                    result,
                                ) {
                                    match runtime
                                        .inputs
                                        .track_validated(
                                            &activation.effective_id,
                                            CachedHook::FilterCandidates,
                                            Some(&root.root),
                                            &record.evidence,
                                        )
                                        .await
                                    {
                                        Ok(()) => {
                                            state.commit_validated(
                                                &activation.effective_id,
                                                validated,
                                            );
                                            self.metrics.inference_hits += 1;
                                            self.note_inference_outcome(
                                                &activation.effective_id,
                                                Some(&root.root),
                                                true,
                                            );
                                            hit = true;
                                            break;
                                        }
                                        Err(
                                            InputValidationError::Cancelled,
                                        ) => {
                                            return Err(StageError::Cancelled);
                                        }
                                        Err(_) => {
                                            self.metrics.inference_misses += 1;
                                            self.note_inference_outcome(
                                                &activation.effective_id,
                                                Some(&root.root),
                                                false,
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        if !hit {
                            live_roots.push(root.clone());
                        }
                    }
                    offset += consumed;
                }
            } else {
                live_roots = roots;
            }
            if live_roots.is_empty() {
                continue;
            }

            let batches = bounded_batches(
                live_roots.iter().map(|root| root.root.clone()).collect(),
                &self.config.batches,
            );
            let by_root: BTreeMap<ProjectRootId, AssignedRoot> = live_roots
                .into_iter()
                .map(|root| (root.root.clone(), root))
                .collect();
            let mut requests = Vec::with_capacity(batches.len());
            for batch in batches {
                let request_roots: Vec<CandidateRoot> = batch
                    .iter()
                    .filter_map(|root| by_root.get(root))
                    .map(|assigned| CandidateRoot {
                        root: assigned.root.clone(),
                        markers: assigned.markers.clone(),
                        state: stage
                            .state
                            .root_state(
                                &activation.effective_id,
                                &assigned.root,
                            )
                            .cloned(),
                    })
                    .collect();
                let request = omni_plugin::FilterCandidatesRequest {
                    envelope: self.envelope(
                        activation,
                        PluginHook::FilterCandidates,
                        stage.state.workspace.clone(),
                    ),
                    roots: request_roots,
                };
                requests.push((batch, request));
            }
            let activation_id = activation.effective_id.clone();
            let mut live_records = Vec::new();
            let mut validate =
                |batch: Vec<ProjectRootId>,
                 response: omni_plugin::FilterCandidatesResponse|
                 -> Result<(), StageError> {
                    let reported: Vec<ProjectRootId> = response
                        .results
                        .iter()
                        .map(|result| result.root.clone())
                        .collect();
                    validate_root_coverage(&batch, &reported).map_err(
                        |source| StageError::Output {
                            activation: activation_id.clone(),
                            hook: "filter-candidates",
                            source,
                        },
                    )?;
                    for result in response.results {
                        let root = result.root.clone();
                        let evidence = runtime.as_ref().map(|runtime| {
                            runtime.inputs.evidence_for(
                                &activation_id,
                                CachedHook::FilterCandidates,
                                Some(&root),
                            )
                        });
                        let record = identities
                            .get(&(activation_id.clone(), root.clone()))
                            .zip(evidence)
                            .map(|(identity, evidence)| InferenceRecord {
                                format:
                                    crate::inference_cache::INFERENCE_RECORD_FORMAT_VERSION,
                                hook: CachedHook::FilterCandidates,
                                activation: activation_id.clone(),
                                root: Some(root.clone()),
                                identity: identity.clone(),
                                outcome: CachedOutcome::FilterCandidates {
                                    disposition: result.disposition,
                                },
                                state: result.state.clone(),
                                claims: Vec::new(),
                                notices: result.notices.clone(),
                                dependencies: Vec::new(),
                                extra_inputs: result.extra_inputs.clone(),
                                evidence,
                            });
                        state.apply_result(&activation_id, result)?;
                        if let Some(record) = record {
                            live_records.push(record);
                        }
                    }
                    Ok(())
                };
            if let Some(inputs) = self.input_attribution() {
                for (batch, _) in &requests {
                    inputs.begin_batch(
                        &activation.effective_id,
                        CachedHook::FilterCandidates,
                        batch,
                    );
                }
            }
            dispatch_filter_batches(
                handler,
                requests,
                state_snapshot,
                self.cancellation.clone(),
                activation.effective_id.clone(),
                self.config.batches.max_concurrency,
                &mut validate,
            )
            .await?;
            for record in live_records {
                self.cache_record(record)?;
            }
        }

        for (activation, roots) in &state.declined {
            for root in roots {
                self.dispositions
                    .mark_filter_declined(activation, root.clone());
            }
        }
        state.pending.apply(&mut self.committed);
        self.filter_extra_inputs.extend(state.extra_inputs);
        Ok(FilterStageOutcome {
            declined: state.declined,
            notice_count: state.notice_count,
        })
    }

    // ------------------------------------------------------------ inference

    async fn run_inference_stage_inner(
        &mut self,
        assignments: &Assignments,
    ) -> Result<InferenceStageOutcome, StageError> {
        if self.is_idle() {
            return Ok(InferenceStageOutcome::default());
        }
        if self.inference_ran {
            return Err(StageError::InvalidParticipation {
                message: "the inference stage runs once per pass".into(),
            });
        }
        self.inference_ran = true;
        let stage = self.committed.snapshot();
        let mut state = InferenceStageState::new(self.dispositions.clone());
        let mut identities = BTreeMap::new();
        let runtime = self.inference.clone();

        for activation_id in assignments.keys() {
            let Some(activation) = self.graph.get(activation_id) else {
                return Err(StageError::UnknownActivation {
                    activation: activation_id.clone(),
                });
            };
            if activation
                .module
                .participation
                .as_ref()
                .is_some_and(|participation| {
                    participation.mode
                        == omni_plugin_configurations::ParticipationMode::ResolutionOnly
                })
            {
                return Err(StageError::ResolutionOnlyInference {
                    activation: activation_id.clone(),
                });
            }
            if !activation.has_hook(PluginHook::InferProjects) {
                return Err(StageError::MissingHandler {
                    activation: activation_id.clone(),
                    stage: "infer-projects",
                });
            }
        }

        let assigned_roots = assignment_roots(assignments);
        let assignments = &normalize_assignments(assignments);
        let participants: Vec<Activation> =
            self.graph.inference_order().into_iter().cloned().collect();
        for activation in &participants {
            if !self.check_scheduled(activation) {
                continue;
            }
            if let Some(participation) = &activation.module.participation
                && participation.mode
                    == omni_plugin_configurations::ParticipationMode::ResolutionOnly
            {
                return Err(StageError::ResolutionOnlyInference {
                    activation: activation.effective_id.clone(),
                });
            }
            let Some(requested) = assignments.get(&activation.effective_id)
            else {
                continue;
            };
            let roots: Vec<AssignedRoot> = Self::sorted_roots(
                requested
                    .iter()
                    .filter(|root| {
                        state.dispositions.inference_eligible(
                            &activation.effective_id,
                            &root.root,
                        )
                    })
                    .cloned()
                    .collect(),
            );
            Self::check_assignments(&activation.effective_id, &roots)?;
            if roots.is_empty() {
                continue;
            }
            let state_snapshot = stage.state.snapshot(&activation.effective_id);
            let handler = activation
                .handlers
                .infer_projects
                .clone()
                .expect("declared hook has a handler");

            // One frozen producer-claim view for every batch of this
            // activation.
            let mut raw_rows: Vec<omni_plugin::RawClaimRow> =
                stage.claims.iter().map(map_stored_claim).collect();
            for producer_id in self.graph.ids() {
                if producer_id == &activation.effective_id {
                    break;
                }
                if let Some(claims) = state.producer_claims.get(producer_id) {
                    raw_rows.extend(claims.iter().map(map_stored_claim));
                }
            }
            let mut bindings = BTreeMap::new();
            let mut handles = BTreeMap::new();
            for binding in activation.bindings.values() {
                if binding.read_claims {
                    bindings
                        .insert(binding.slot.clone(), binding.producer.clone());
                    handles.insert(
                        binding.slot.clone(),
                        omni_plugin::DependencyHandle::new(format!(
                            "claims/{}/{}",
                            activation.effective_id, binding.slot
                        )),
                    );
                }
            }
            let mut auth: ClaimQueryAuthorization =
                build_authorization(&self.graph, activation, &assigned_roots);
            add_row_subjects(
                &mut auth,
                &activation.effective_id,
                &bindings,
                &raw_rows,
            );
            let grants_id =
                serde_json::to_string(&grant_identity(&self.graph, activation))
                    .expect("grant identity serializes");
            let claims_stage = ClaimStage::new(
                activation.effective_id.clone(),
                QueryStage::Inference,
                self.negotiated
                    .as_ref()
                    .map(|session| session.api.clone())
                    .unwrap_or_else(omni_plugin::contract::module_api_version),
                ClaimStage::snapshot_fingerprint(&raw_rows),
                grants_id,
                bindings,
                auth,
                raw_rows,
            );
            let authorization = claims_stage.authorization_digest();
            let grant_identity = grant_identity(&self.graph, activation);
            let input_scopes = activation_input_scopes(activation).ok();

            let mut prior_by_root: BTreeMap<
                ProjectRootId,
                Vec<omni_plugin::ProducerContribution>,
            > = BTreeMap::new();
            let has_contributions = activation
                .bindings
                .values()
                .any(|binding| binding.read_contributions);
            let mut root_identities: Vec<Option<String>> =
                Vec::with_capacity(roots.len());
            for root in &roots {
                let prior = if has_contributions {
                    materialize_prior_contributions(
                        &self.graph,
                        activation,
                        &root.root,
                        &state.accepted,
                        &state.declined_outputs,
                    )?
                } else {
                    Vec::new()
                };
                if has_contributions {
                    prior_by_root.insert(root.root.clone(), prior.clone());
                }
                let identity = match (&activation.artifact_identity, &input_scopes)
                {
                    (Some(artifact), Some(scopes))
                    if self.config.identity.cache_enabled() =>
                Some(
                        crate::identity::HookIdentityInputs {
                            hook: CachedHook::InferProjects.as_str(),
                            activation: &activation.effective_id,
                            canonical_name: &activation.canonical_name,
                            artifact,
                            options: &activation.options,
                            protocol: self
                                .negotiated
                                .as_ref()
                                .map(|session| &session.envelope)
                                .unwrap_or(&omni_plugin::contract::envelope_version()),
                            api: self
                                .negotiated
                                .as_ref()
                                .map(|session| &session.api)
                                .unwrap_or(&omni_plugin::contract::module_api_version()),
                            features: self
                                .negotiated
                                .as_ref()
                                .map(|session| session.features.as_slice())
                                .unwrap_or(&[]),
                            identity: &self.config.identity,
                            grants: &grant_identity,
                            authorization: &authorization,
                            claim_view: &claims_stage.snapshot_id,
                            producer_contributions:
                                &crate::identity::producer_contribution_identity(
                                    &prior,
                                ),
                            input_scopes: scopes,
                            state: &state_snapshot,
                            target: Some(&root.root),
                            markers: &root.markers,
                            index_snapshot: Some(
                                crate::services::EmptyIndex::fingerprint(),
                            ),
                            catalog_snapshot: None,
                        }
                        .fingerprint(),
                    ),
                    _ => None,
                };
                if let Some(identity) = &identity {
                    identities.insert(
                        (activation.effective_id.clone(), root.root.clone()),
                        identity.clone(),
                    );
                }
                root_identities.push(identity);
            }

            let mut live_roots = Vec::new();
            if let Some(runtime) = &runtime {
                let mut session =
                    runtime.cache.begin_lookup_session(&runtime.scope).await;
                let mut offset = 0usize;
                while offset < roots.len() {
                    let end = (offset + LOOKUP_CHUNK_SIZE).min(roots.len());
                    let root_chunk = &roots[offset..end];
                    let identity_chunk = &root_identities[offset..end];
                    let mut chunk_records = self
                        .cached_records_chunk(
                            runtime,
                            session.as_mut(),
                            identity_chunk,
                            CachedHook::InferProjects,
                            &activation.effective_id,
                            root_chunk,
                        )
                        .await?;
                    let consumed = chunk_records.len();
                    for (root, (identity, records)) in
                        root_chunk[..consumed].iter().zip(
                            identity_chunk[..consumed]
                                .iter()
                                .zip(chunk_records.drain(..)),
                        )
                    {
                        let mut hit = None;
                        if identity.is_some() {
                            for record in records {
                                if !self
                                    .validate_candidate(
                                        runtime,
                                        CachedHook::InferProjects,
                                        &activation.effective_id,
                                        Some(&root.root),
                                        &record,
                                    )
                                    .await?
                                {
                                    continue;
                                }
                                let result = infer_result_from_record(
                                    &root.root, &record,
                                );
                                if let Ok(validated) =
                                    state.validate_result(activation, result)
                                {
                                    match runtime
                                        .inputs
                                        .track_validated(
                                            &activation.effective_id,
                                            CachedHook::InferProjects,
                                            Some(&root.root),
                                            &record.evidence,
                                        )
                                        .await
                                    {
                                        Ok(()) => {
                                            state.commit_validated(
                                                activation, validated,
                                            );
                                            self.metrics.inference_hits += 1;
                                            self.note_inference_outcome(
                                                &activation.effective_id,
                                                Some(&root.root),
                                                true,
                                            );
                                            hit = Some(record);
                                            break;
                                        }
                                        Err(
                                            InputValidationError::Cancelled,
                                        ) => {
                                            return Err(StageError::Cancelled);
                                        }
                                        Err(_) => {
                                            self.metrics.inference_misses += 1;
                                            self.note_inference_outcome(
                                                &activation.effective_id,
                                                Some(&root.root),
                                                false,
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        if hit.is_none() {
                            live_roots.push(root.clone());
                        }
                    }
                    offset += consumed;
                }
            } else {
                live_roots = roots;
            }

            if live_roots.is_empty() {
                continue;
            }

            let batches = bounded_batches(
                live_roots.iter().map(|root| root.root.clone()).collect(),
                &self.config.batches,
            );
            let by_root: BTreeMap<ProjectRootId, AssignedRoot> = live_roots
                .into_iter()
                .map(|root| (root.root.clone(), root))
                .collect();

            for batch in batches {
                if let Some(inputs) = self.input_attribution() {
                    inputs.begin_batch(
                        &activation.effective_id,
                        CachedHook::InferProjects,
                        &batch,
                    );
                }
                let inference_roots: Vec<InferenceRoot> = batch
                    .iter()
                    .filter_map(|root| by_root.get(root))
                    .map(|assigned| InferenceRoot {
                        root: assigned.root.clone(),
                        markers: assigned.markers.clone(),
                        state: stage
                            .state
                            .root_state(
                                &activation.effective_id,
                                &assigned.root,
                            )
                            .cloned(),
                    })
                    .collect();
                let contributions: BTreeMap<
                    ProjectRootId,
                    Vec<omni_plugin::ProducerContribution>,
                > = batch
                    .iter()
                    .filter_map(|root| {
                        prior_by_root
                            .get(root)
                            .map(|prior| (root.clone(), prior.clone()))
                    })
                    .collect();
                let request = InferProjectsRequest {
                    envelope: self.envelope(
                        activation,
                        PluginHook::InferProjects,
                        stage.state.workspace.clone(),
                    ),
                    roots: inference_roots,
                    dependency_handles: handles.clone(),
                    producer_contributions: contributions,
                };
                let cancellation = self.cancellation.clone();
                let invocation_claims =
                    Arc::new(claims_stage.fresh_invocation());
                let response = {
                    let inputs: Arc<dyn omni_plugin::TrackedInputs> = self
                        .tracked_inputs
                        .clone()
                        .unwrap_or_else(|| Arc::new(UnavailableInputs));
                    let context = InferenceContext {
                        inputs: inputs.as_ref(),
                        claims: invocation_claims.as_ref(),
                        state: &state_snapshot,
                        cancellation: cancellation.as_ref(),
                        owned: Some(OwnedPluginServices {
                            inputs: Some(Arc::clone(&inputs)),
                            claims: Some(invocation_claims.clone()),
                            cancellation: Some(Arc::clone(&cancellation)),
                            state: Some(Arc::new(state_snapshot.clone())),
                            ..Default::default()
                        }),
                    };
                    cancellable(
                        cancellation.as_ref(),
                        handler.infer_projects(&context, request),
                    )
                    .await?
                };
                if let Some(error) = invocation_claims.first_error() {
                    return Err(StageError::Query {
                        activation: activation.effective_id.clone(),
                        source: error,
                    });
                }
                let response = match response {
                    Ok(response) => response,
                    Err(error) => {
                        return Err(StageError::Handler {
                            activation: activation.effective_id.clone(),
                            hook: "infer-projects",
                            source: error,
                        });
                    }
                };
                let reported: Vec<ProjectRootId> = response
                    .results
                    .iter()
                    .map(|result| result.root.clone())
                    .collect();
                validate_root_coverage(&batch, &reported).map_err(
                    |source| StageError::Output {
                        activation: activation.effective_id.clone(),
                        hook: "infer-projects",
                        source,
                    },
                )?;
                let response_results = response.results;
                for result in response_results {
                    let root = result.root.clone();
                    let evidence = runtime.as_ref().map(|runtime| {
                        runtime.inputs.evidence_for(
                            &activation.effective_id,
                            CachedHook::InferProjects,
                            Some(&root),
                        )
                    });
                    let record = identity_for(&identities, activation, &root)
                        .zip(evidence)
                        .map(|(identity, evidence)| InferenceRecord {
                            format:
                                crate::inference_cache::INFERENCE_RECORD_FORMAT_VERSION,
                            hook: CachedHook::InferProjects,
                            activation: activation.effective_id.clone(),
                            root: Some(root.clone()),
                            identity,
                            outcome: CachedOutcome::InferProjects {
                                outcome: result.outcome.clone(),
                            },
                            state: result.state.clone(),
                            claims: result.claims.clone(),
                            notices: result.notices.clone(),
                            dependencies: Vec::new(),
                            extra_inputs: Vec::new(),
                            evidence,
                        });
                    state.apply_result(activation, result)?;
                    if let Some(record) = record {
                        self.cache_record(record)?;
                    }
                }
            }
        }

        for (activation, roots) in std::mem::take(&mut state.accepted) {
            for (root, contribution) in roots {
                state.pending.record_contribution(
                    root,
                    activation.clone(),
                    contribution,
                );
            }
        }
        state.pending.apply(&mut self.committed);
        self.dispositions = state.dispositions;
        self.inference_identities.extend(identities);
        Ok(InferenceStageOutcome {
            accepted: self.dispositions.accepted.clone(),
            declined: self.dispositions.inference_declined.clone(),
            notice_count: state.notice_count,
            claim_count: state.claim_count,
        })
    }

    async fn cached_records(
        &mut self,
        runtime: &crate::inference_cache::InferenceRuntime,
        identity: &str,
        hook: CachedHook,
        activation: &str,
        root: Option<&ProjectRootId>,
    ) -> Result<Vec<InferenceRecord>, StageError> {
        self.metrics.inference_lookups += 1;
        let records = self
            .lookup_records(runtime, identity, hook, activation, root)
            .await?;
        if records.is_empty() {
            self.metrics.inference_misses += 1;
            self.note_inference_outcome(activation, root, false);
        }
        Ok(records)
    }

    async fn cached_records_chunk(
        &mut self,
        runtime: &crate::inference_cache::InferenceRuntime,
        session: &mut dyn omni_cache::inference::InferenceLookupSession,
        identities: &[Option<String>],
        hook: CachedHook,
        activation: &str,
        roots: &[AssignedRoot],
    ) -> Result<Vec<Vec<InferenceRecord>>, StageError> {
        let mut indices = Vec::new();
        let mut hashes = Vec::new();
        for (index, identity) in identities.iter().enumerate() {
            if let Some(identity) = identity {
                indices.push(index);
                hashes.push(identity.clone());
            }
        }
        if hashes.is_empty() {
            return Ok(vec![Vec::new(); roots.len()]);
        }
        if self.cancellation.is_cancelled() {
            return Err(StageError::Cancelled);
        }
        if !runtime.inputs.is_available()
            || !crate::identity::host_build_identity_available()
        {
            for &index in &indices {
                self.metrics.inference_lookups += 1;
                self.metrics.inference_misses += 1;
                self.note_inference_outcome(
                    activation,
                    Some(&roots[index].root),
                    false,
                );
            }
            return Ok(vec![Vec::new(); roots.len()]);
        }
        let batch_outcomes = session
            .lookup_chunk(omni_cache::inference::BatchLookupRequest {
                scope: &runtime.scope,
                format: crate::identity::INFERENCE_CACHE_FORMAT_VERSION,
                host_impl: crate::identity::host_build_id_str(),
                lookup_hashes: &hashes,
                max_candidates: usize::MAX,
                max_body_bytes: u64::MAX,
                max_total_bytes: u64::MAX,
                max_batch_bytes: LOOKUP_CHUNK_MAX_BYTES,
            })
            .await;
        if self.cancellation.is_cancelled() {
            return Err(StageError::Cancelled);
        }
        let consumed = if batch_outcomes.len() < hashes.len() {
            indices[batch_outcomes.len()]
        } else {
            roots.len()
        };
        let mut out = vec![Vec::new(); consumed];
        for ((&index, hash), outcome) in
            indices.iter().zip(hashes.iter()).zip(batch_outcomes)
        {
            self.metrics.inference_lookups += 1;
            let root = Some(&roots[index].root);
            runtime.inputs.begin_invocation(activation, hook, root);
            let candidates = match outcome {
                Ok(candidates) => candidates,
                Err(error) => {
                    self.cache_warn_at(
                        "plugin_host.inference_cache_lookup_failed",
                        format!("inference cache lookup failed: {error}"),
                        activation,
                        hook,
                        root,
                    );
                    self.metrics.inference_misses += 1;
                    self.note_inference_outcome(activation, root, false);
                    continue;
                }
            };
            let records = self
                .decode_candidates(candidates, hook, activation, root, hash);
            if records.is_empty() {
                self.metrics.inference_misses += 1;
                self.note_inference_outcome(activation, root, false);
            }
            out[index] = records;
        }
        Ok(out)
    }

    fn decode_candidates(
        &mut self,
        candidates: Vec<omni_cache::inference::CacheCandidate>,
        hook: CachedHook,
        activation: &str,
        root: Option<&ProjectRootId>,
        identity: &str,
    ) -> Vec<InferenceRecord> {
        let mut records = Vec::with_capacity(candidates.len());
        for candidate in candidates {
            let Ok(record) = InferenceRecord::decode(&candidate.body) else {
                self.cache_warn_at(
                    "plugin_host.inference_cache_record_corrupt",
                    "an inference cache record could not be decoded",
                    activation,
                    hook,
                    root,
                );
                continue;
            };
            if record
                .validate_target(hook, activation, root, identity)
                .is_err()
            {
                continue;
            }
            records.push(record);
        }
        records
    }

    async fn lookup_records(
        &mut self,
        runtime: &crate::inference_cache::InferenceRuntime,
        identity: &str,
        hook: CachedHook,
        activation: &str,
        root: Option<&ProjectRootId>,
    ) -> Result<Vec<InferenceRecord>, StageError> {
        if self.cancellation.is_cancelled() {
            return Err(StageError::Cancelled);
        }
        if !runtime.inputs.is_available()
            || !crate::identity::host_build_identity_available()
        {
            return Ok(Vec::new());
        }
        runtime.inputs.begin_invocation(activation, hook, root);
        let candidates = match runtime
            .cache
            .lookup(omni_cache::inference::LookupRequest {
                scope: &runtime.scope,
                format: crate::identity::INFERENCE_CACHE_FORMAT_VERSION,
                host_impl: crate::identity::host_build_id_str(),
                lookup_hash: identity,
                max_candidates: usize::MAX,
                max_body_bytes: u64::MAX,
                max_total_bytes: u64::MAX,
                attempted_bytes: Default::default(),
            })
            .await
        {
            Ok(candidates) => candidates,
            Err(error) => {
                self.cache_warn_at(
                    "plugin_host.inference_cache_lookup_failed",
                    format!("inference cache lookup failed: {error}"),
                    activation,
                    hook,
                    root,
                );
                return Ok(Vec::new());
            }
        };
        if self.cancellation.is_cancelled() {
            return Err(StageError::Cancelled);
        }
        Ok(
            self.decode_candidates(
                candidates, hook, activation, root, identity,
            ),
        )
    }

    /// Charge and validate one candidate immediately before the stage applies
    /// it. Callers stop at the first applied candidate, so alternatives are
    /// never charged.
    async fn validate_candidate(
        &mut self,
        runtime: &crate::inference_cache::InferenceRuntime,
        hook: CachedHook,
        activation: &str,
        root: Option<&ProjectRootId>,
        record: &InferenceRecord,
    ) -> Result<bool, StageError> {
        match runtime
            .inputs
            .validate_evidence(activation, hook, root, &record.evidence)
            .await
        {
            Ok(EvidenceValidation::Unchanged) => {
                if self.cancellation.is_cancelled() {
                    return Err(StageError::Cancelled);
                }
                Ok(true)
            }
            Ok(EvidenceValidation::Changed { .. }) => {
                self.metrics.inference_misses += 1;
                self.note_inference_outcome(activation, root, false);
                Ok(false)
            }
            Err(InputValidationError::Cancelled) => Err(StageError::Cancelled),
            Err(_) => {
                self.metrics.inference_misses += 1;
                self.note_inference_outcome(activation, root, false);
                Ok(false)
            }
        }
    }

    fn cache_record(
        &mut self,
        record: InferenceRecord,
    ) -> Result<(), StageError> {
        let Some(runtime) = &self.inference else {
            return Ok(());
        };
        if !runtime.inputs.is_available()
            || !crate::identity::host_build_identity_available()
        {
            return Ok(());
        }
        self.provisional.push(record);
        Ok(())
    }

    // ----------------------------------------------------------- resolution

    async fn run_resolution_stage_inner(
        &mut self,
        assignments: &Assignments,
    ) -> Result<ResolutionStageOutcome, StageError> {
        if self.is_idle() {
            return Ok(ResolutionStageOutcome::default());
        }
        let stage = self.committed.snapshot();
        let mut state = ResolutionStageState::default();
        let runtime = self.inference.clone();
        let mut identities: BTreeMap<(String, ProjectRootId), String> =
            BTreeMap::new();
        let assigned_roots = assignment_roots(assignments);

        let participants: Vec<Activation> =
            self.graph.resolution_order().into_iter().cloned().collect();
        for activation in &participants {
            if !self.check_scheduled(activation) {
                continue;
            }
            let Some(requested) = assignments.get(&activation.effective_id)
            else {
                continue;
            };
            let resolution_only = activation
                .module
                .participation
                .as_ref()
                .is_some_and(|participation| {
                    participation.mode
                        == omni_plugin_configurations::ParticipationMode::ResolutionOnly
                });
            let dispositions = &self.dispositions;
            let explicit_roots = &self.explicit_roots;
            let roots: Vec<AssignedRoot> = Self::sorted_roots(
                requested
                    .iter()
                    .filter(|root| {
                        dispositions
                            .filter_kept(&activation.effective_id, &root.root)
                            && dispositions
                                .root_survives(&root.root, explicit_roots)
                            && (resolution_only
                                || dispositions.resolution_eligible(
                                    &activation.effective_id,
                                    &root.root,
                                ))
                    })
                    .cloned()
                    .collect(),
            );
            Self::check_assignments(&activation.effective_id, &roots)?;
            if roots.is_empty() {
                continue;
            }
            let state_snapshot = stage.state.snapshot(&activation.effective_id);
            let handler = activation
                .handlers
                .resolve_dependencies
                .clone()
                .expect("declared hook has a handler");
            let raw_rows: Vec<omni_plugin::RawClaimRow> =
                stage.claims.iter().map(map_stored_claim).collect();
            let bindings: BTreeMap<String, String> = activation
                .bindings
                .values()
                .filter(|binding| binding.read_claims)
                .map(|binding| (binding.slot.clone(), binding.producer.clone()))
                .collect();
            let mut auth =
                build_authorization(&self.graph, activation, &assigned_roots);
            add_row_subjects(
                &mut auth,
                &activation.effective_id,
                &bindings,
                &raw_rows,
            );
            let claims_stage = ClaimStage::new(
                activation.effective_id.clone(),
                QueryStage::Resolution,
                self.negotiated
                    .as_ref()
                    .map(|session| session.api.clone())
                    .unwrap_or_else(omni_plugin::contract::module_api_version),
                ClaimStage::snapshot_fingerprint(&raw_rows),
                serde_json::to_string(&grant_identity(&self.graph, activation))
                    .expect("grant identity serializes"),
                bindings,
                auth,
                raw_rows,
            );
            let authorization = claims_stage.authorization_digest();
            let grant_identity = grant_identity(&self.graph, activation);
            let input_scopes = activation_input_scopes(activation).ok();
            let catalog_fingerprint = self.catalog.fingerprint();
            let mut root_identities: Vec<Option<String>> =
                Vec::with_capacity(roots.len());
            for root in &roots {
                let identity =
                    match (&activation.artifact_identity, &input_scopes) {
                        (Some(artifact), Some(scopes))
                            if self.config.identity.cache_enabled() =>
                        {
                            Some(
                                crate::identity::HookIdentityInputs {
                                    hook: CachedHook::ResolveDependencies
                                        .as_str(),
                                    activation: &activation.effective_id,
                                    canonical_name: &activation.canonical_name,
                                    artifact,
                                    options: &activation.options,
                                    protocol: self
                                        .negotiated
                                        .as_ref()
                                        .map(|session| &session.envelope)
                                        .unwrap_or(&omni_plugin::contract::envelope_version()),
                                    api: self
                                        .negotiated
                                        .as_ref()
                                        .map(|session| &session.api)
                                        .unwrap_or(&omni_plugin::contract::module_api_version()),
                                    features: self
                                        .negotiated
                                        .as_ref()
                                        .map(|session| {
                                            session.features.as_slice()
                                        })
                                        .unwrap_or(&[]),
                                    identity: &self.config.identity,
                                    grants: &grant_identity,
                                    authorization: &authorization,
                                    claim_view: &claims_stage.snapshot_id,
                                    producer_contributions: &[],
                                    input_scopes: scopes,
                                    state: &state_snapshot,
                                    target: Some(&root.root),
                                    markers: &[],
                                    index_snapshot: None,
                                    catalog_snapshot: Some(
                                        &catalog_fingerprint,
                                    ),
                                }
                                .fingerprint(),
                            )
                        }
                        _ => None,
                    };
                if let Some(identity) = &identity {
                    identities.insert(
                        (activation.effective_id.clone(), root.root.clone()),
                        identity.clone(),
                    );
                }
                root_identities.push(identity);
            }
            let mut live_roots = Vec::new();
            if let Some(runtime) = &runtime {
                let mut session =
                    runtime.cache.begin_lookup_session(&runtime.scope).await;
                let mut offset = 0usize;
                while offset < roots.len() {
                    let end = (offset + LOOKUP_CHUNK_SIZE).min(roots.len());
                    let root_chunk = &roots[offset..end];
                    let identity_chunk = &root_identities[offset..end];
                    let mut chunk_records = self
                        .cached_records_chunk(
                            runtime,
                            session.as_mut(),
                            identity_chunk,
                            CachedHook::ResolveDependencies,
                            &activation.effective_id,
                            root_chunk,
                        )
                        .await?;
                    let consumed = chunk_records.len();
                    for (root, (identity, records)) in
                        root_chunk[..consumed].iter().zip(
                            identity_chunk[..consumed]
                                .iter()
                                .zip(chunk_records.drain(..)),
                        )
                    {
                        let mut hit = false;
                        if identity.is_some() {
                            for record in records {
                                if !self
                                    .validate_candidate(
                                        runtime,
                                        CachedHook::ResolveDependencies,
                                        &activation.effective_id,
                                        Some(&root.root),
                                        &record,
                                    )
                                    .await?
                                {
                                    continue;
                                }
                                let result = resolve_result_from_record(
                                    &root.root, &record,
                                );
                                if let Ok(validated) = state.validate_result(
                                    &activation.effective_id,
                                    result,
                                ) {
                                    match runtime
                                        .inputs
                                        .track_validated(
                                            &activation.effective_id,
                                            CachedHook::ResolveDependencies,
                                            Some(&root.root),
                                            &record.evidence,
                                        )
                                        .await
                                    {
                                        Ok(()) => {
                                            state.commit_validated(
                                                &activation.effective_id,
                                                validated,
                                            );
                                            self.metrics.inference_hits += 1;
                                            self.note_inference_outcome(
                                                &activation.effective_id,
                                                Some(&root.root),
                                                true,
                                            );
                                            hit = true;
                                            break;
                                        }
                                        Err(
                                            InputValidationError::Cancelled,
                                        ) => {
                                            return Err(StageError::Cancelled);
                                        }
                                        Err(_) => {
                                            self.metrics.inference_misses += 1;
                                            self.note_inference_outcome(
                                                &activation.effective_id,
                                                Some(&root.root),
                                                false,
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        if !hit {
                            live_roots.push(root.clone());
                        }
                    }
                    offset += consumed;
                }
            } else {
                live_roots = roots;
            }
            if live_roots.is_empty() {
                continue;
            }
            let batches = bounded_batches(
                live_roots.iter().map(|root| root.root.clone()).collect(),
                &self.config.batches,
            );
            let by_root: BTreeMap<ProjectRootId, AssignedRoot> = live_roots
                .into_iter()
                .map(|root| (root.root.clone(), root))
                .collect();
            let mut live_records = Vec::new();
            let catalog = Arc::new(StaticCatalog {
                roots: self.catalog.roots.clone(),
            });
            for batch in batches {
                if let Some(inputs) = self.input_attribution() {
                    inputs.begin_batch(
                        &activation.effective_id,
                        CachedHook::ResolveDependencies,
                        &batch,
                    );
                }
                let request_roots: Vec<omni_plugin::ResolutionRoot> = batch
                    .iter()
                    .filter_map(|root| by_root.get(root))
                    .map(|assigned| omni_plugin::ResolutionRoot {
                        root: assigned.root.clone(),
                        state: stage
                            .state
                            .root_state(
                                &activation.effective_id,
                                &assigned.root,
                            )
                            .cloned(),
                    })
                    .collect();
                let request = ResolveDependenciesRequest {
                    envelope: self.envelope(
                        activation,
                        PluginHook::ResolveDependencies,
                        stage.state.workspace.clone(),
                    ),
                    roots: request_roots,
                };
                let cancellation = self.cancellation.clone();
                let invocation_claims =
                    Arc::new(claims_stage.fresh_invocation());
                let catalog = Arc::clone(&catalog);
                let response = {
                    let context = ResolutionContext {
                        claims: invocation_claims.as_ref(),
                        catalog: catalog.as_ref(),
                        state: &state_snapshot,
                        cancellation: cancellation.as_ref(),
                        owned: Some(OwnedPluginServices {
                            claims: Some(invocation_claims.clone()),
                            catalog: Some(catalog.clone()),
                            cancellation: Some(Arc::clone(&cancellation)),
                            state: Some(Arc::new(state_snapshot.clone())),
                            ..Default::default()
                        }),
                    };
                    cancellable(
                        cancellation.as_ref(),
                        handler.resolve_dependencies(&context, request),
                    )
                    .await?
                    .map_err(|error| {
                        StageError::Handler {
                            activation: activation.effective_id.clone(),
                            hook: "resolve-dependencies",
                            source: error,
                        }
                    })?
                };
                if let Some(error) = invocation_claims.first_error() {
                    return Err(StageError::Query {
                        activation: activation.effective_id.clone(),
                        source: error,
                    });
                }
                let reported: Vec<ProjectRootId> = response
                    .results
                    .iter()
                    .map(|result| result.root.clone())
                    .collect();
                validate_root_coverage(&batch, &reported).map_err(
                    |source| StageError::Output {
                        activation: activation.effective_id.clone(),
                        hook: "resolve-dependencies",
                        source,
                    },
                )?;
                for result in response.results {
                    let root = result.root.clone();
                    let evidence = runtime.as_ref().map(|runtime| {
                        runtime.inputs.evidence_for(
                            &activation.effective_id,
                            CachedHook::ResolveDependencies,
                            Some(&root),
                        )
                    });
                    let record = identities
                        .get(&(activation.effective_id.clone(), root.clone()))
                        .zip(evidence)
                        .map(|(identity, evidence)| InferenceRecord {
                            format:
                                crate::inference_cache::INFERENCE_RECORD_FORMAT_VERSION,
                            hook: CachedHook::ResolveDependencies,
                            activation: activation.effective_id.clone(),
                            root: Some(root.clone()),
                            identity: identity.clone(),
                            outcome: CachedOutcome::ResolveDependencies {},
                            state: result.state.clone(),
                            claims: Vec::new(),
                            notices: result.notices.clone(),
                            dependencies: result.dependencies.clone(),
                            extra_inputs: Vec::new(),
                            evidence,
                        });
                    state.apply_result(&activation.effective_id, result)?;
                    if let Some(record) = record {
                        live_records.push(record);
                    }
                }
            }
            for record in live_records {
                self.cache_record(record)?;
            }
        }

        let edges = state.pending.edges.clone();
        state.pending.apply(&mut self.committed);
        Ok(ResolutionStageOutcome {
            resolved: edges,
            notice_count: state.notice_count,
        })
    }

    // -------------------------------------------------------------- observe

    /// Run observe over frozen views.
    ///
    /// `subjects` maps each activation to the accepted roots that survive as
    /// runnable projects. Observe never sees a root another activation accepted.
    async fn run_observe_stage_inner(
        &mut self,
        subjects: &BTreeMap<String, BTreeSet<ProjectRootId>>,
    ) -> Result<ObserveStageOutcome, StageError> {
        if self.is_idle() {
            return Ok(ObserveStageOutcome::default());
        }
        let stage = self.committed.snapshot();
        let mut notices = Vec::new();
        let mut inspection_count = 0usize;
        let mut notice_count = 0usize;
        let assigned_roots: BTreeMap<String, BTreeSet<ProjectRootId>> = self
            .graph
            .activations()
            .map(|activation| {
                let accepted = self
                    .dispositions
                    .accepted
                    .get(&activation.effective_id)
                    .cloned()
                    .unwrap_or_default();
                let visible = subjects
                    .get(&activation.effective_id)
                    .map(|requested| {
                        requested
                            .intersection(&accepted)
                            .cloned()
                            .collect::<BTreeSet<_>>()
                    })
                    .unwrap_or_default();
                (activation.effective_id.clone(), visible)
            })
            .collect();

        let participants: Vec<Activation> = self
            .graph
            .with_hook(PluginHook::Observe)
            .into_iter()
            .cloned()
            .collect();
        let catalog_snapshot = Arc::new(self.catalog.clone());
        let final_projects_snapshot = Arc::new(self.final_projects.clone());
        for activation in &participants {
            if !self.check_scheduled(activation) {
                continue;
            }
            let handler = activation
                .handlers
                .observe
                .clone()
                .expect("declared hook has a handler");
            let activation_subjects = assigned_roots
                .get(&activation.effective_id)
                .cloned()
                .unwrap_or_default();
            let mut state_snapshot =
                stage.state.snapshot(&activation.effective_id);
            state_snapshot
                .roots
                .retain(|root, _| activation_subjects.contains(root));
            let mut auth =
                build_authorization(&self.graph, activation, &assigned_roots);
            auth.observation_subjects =
                activation_subjects.iter().cloned().collect();
            let raw_rows: Vec<omni_plugin::RawClaimRow> =
                stage.claims.iter().map(map_stored_claim).collect();
            let bindings: BTreeMap<String, String> = activation
                .bindings
                .values()
                .filter(|binding| binding.read_claims)
                .map(|binding| (binding.slot.clone(), binding.producer.clone()))
                .collect();
            add_row_subjects(
                &mut auth,
                &activation.effective_id,
                &bindings,
                &raw_rows,
            );
            auth.view_subjects
                .retain(|(_, _, _, root)| activation_subjects.contains(root));
            let claims_stage = ClaimStage::new(
                activation.effective_id.clone(),
                QueryStage::Observation,
                self.negotiated
                    .as_ref()
                    .map(|session| session.api.clone())
                    .unwrap_or_else(omni_plugin::contract::module_api_version),
                ClaimStage::snapshot_fingerprint(&raw_rows),
                serde_json::to_string(&grant_identity(&self.graph, activation))
                    .expect("grant identity serializes"),
                bindings,
                auth,
                raw_rows,
            );
            let request = ObserveRequest {
                envelope: self.envelope(
                    activation,
                    PluginHook::Observe,
                    stage.state.workspace.clone(),
                ),
            };
            let cancellation = self.cancellation.clone();
            let catalog = Arc::new(NarrowedCatalog {
                inner: Arc::clone(&catalog_snapshot),
                allowed: activation_subjects.clone(),
            });
            let final_projects = Arc::new(NarrowedFinalProjects {
                inner: Arc::clone(&final_projects_snapshot),
                allowed: activation_subjects.clone(),
            });
            let invocation_claims = Arc::new(claims_stage.fresh_invocation());
            let response = {
                let context = ObservationContext {
                    claims: invocation_claims.as_ref(),
                    catalog: catalog.as_ref(),
                    final_projects: final_projects.as_ref(),
                    state: &state_snapshot,
                    cancellation: cancellation.as_ref(),
                    owned: Some(OwnedPluginServices {
                        claims: Some(invocation_claims.clone()),
                        catalog: Some(catalog.clone()),
                        final_projects: Some(final_projects.clone()),
                        cancellation: Some(Arc::clone(&cancellation)),
                        state: Some(Arc::new(state_snapshot.clone())),
                        ..Default::default()
                    }),
                };
                cancellable(
                    cancellation.as_ref(),
                    handler.observe(&context, request),
                )
                .await?
                .map_err(|error| StageError::Handler {
                    activation: activation.effective_id.clone(),
                    hook: "observe",
                    source: error,
                })?
            };
            if let Some(error) = invocation_claims.first_error() {
                return Err(StageError::Query {
                    activation: activation.effective_id.clone(),
                    source: error,
                });
            }
            validate_notices(&activation.effective_id, &response.notices)?;
            notice_count += response.notices.len();
            notices.extend(response.notices.into_iter().map(|notice| {
                StoredNotice {
                    activation: activation.effective_id.clone(),
                    stage: "observe".into(),
                    notice,
                }
            }));
            validate_inspection(
                &activation.effective_id,
                &response.inspection,
                &activation_subjects,
            )?;
            inspection_count += response.inspection.len();
        }

        // Only notices are written. A read-only observe cannot mutate state,
        // contributions, claims or edges.
        let pending = PendingCommit {
            notices,
            ..PendingCommit::default()
        };
        pending.apply(&mut self.committed);
        Ok(ObserveStageOutcome {
            notice_count,
            inspection_count,
        })
    }
}

struct InferenceStageState {
    pending: PendingCommit,
    dispositions: Dispositions,
    accepted: BTreeMap<String, BTreeMap<ProjectRootId, ProjectContribution>>,
    declined_outputs: BTreeMap<String, BTreeSet<ProjectRootId>>,
    producer_claims: BTreeMap<String, Vec<StoredClaim>>,
    identity_claims: BTreeMap<IdentityClaimKey, IdentityClaimValue>,
    notice_count: usize,
    claim_count: usize,
}

type IdentityClaimKey = (String, String, String);
type IdentityClaimValue = (String, Option<String>);

struct ValidatedInferenceResult {
    root: ProjectRootId,
    state: omni_plugin::StateUpdate,
    notices: Vec<omni_plugin::Notice>,
    published_claims: Vec<Claim>,
    new_identities: Vec<(IdentityClaimKey, IdentityClaimValue)>,
    outcome: InferenceOutcome,
}

impl InferenceStageState {
    fn new(dispositions: Dispositions) -> Self {
        Self {
            pending: PendingCommit::default(),
            dispositions,
            accepted: BTreeMap::new(),
            declined_outputs: BTreeMap::new(),
            producer_claims: BTreeMap::new(),
            identity_claims: BTreeMap::new(),
            notice_count: 0,
            claim_count: 0,
        }
    }

    fn validate_result(
        &self,
        activation: &Activation,
        result: InferProjectsResult,
    ) -> Result<ValidatedInferenceResult, StageError> {
        validate_notices(&activation.effective_id, &result.notices)?;
        if self
            .pending
            .has_root_state(&activation.effective_id, &result.root)
        {
            return Err(StageError::DuplicateAssignment {
                activation: activation.effective_id.clone(),
                root: result.root,
            });
        }
        let published = validate_inference_claims(
            &activation.effective_id,
            activation,
            &result.root,
            &result.claims,
        )?;
        let mut staged_identities: BTreeMap<
            IdentityClaimKey,
            IdentityClaimValue,
        > = BTreeMap::new();
        for claim in &published {
            if let Claim::PackageIdentity {
                package_system,
                name,
                project_root,
                version,
            } = claim
            {
                let key = (
                    activation.effective_id.clone(),
                    package_system.as_str().to_owned(),
                    project_root.as_str().to_owned(),
                );
                let value = (name.clone(), version.clone());
                if let Some(existing) = self
                    .identity_claims
                    .get(&key)
                    .or_else(|| staged_identities.get(&key))
                {
                    if existing != &value {
                        return Err(StageError::InvalidOutput {
                            activation: activation.effective_id.clone(),
                            hook: "infer-projects",
                            message: format!(
                                "conflicting package identities for `{}` in `{}`",
                                project_root.as_str(),
                                package_system.as_str()
                            ),
                        });
                    }
                } else {
                    staged_identities.insert(key, value);
                }
            }
        }
        if let InferenceOutcome::Accepted { project } = &result.outcome {
            project.validate().map_err(|error| {
                StageError::InvalidContribution {
                    activation: activation.effective_id.clone(),
                    message: error.to_string(),
                }
            })?;
        }
        Ok(ValidatedInferenceResult {
            root: result.root,
            state: result.state,
            notices: result.notices,
            published_claims: published,
            new_identities: staged_identities.into_iter().collect(),
            outcome: result.outcome,
        })
    }

    fn commit_validated(
        &mut self,
        activation: &Activation,
        validated: ValidatedInferenceResult,
    ) {
        self.notice_count += validated.notices.len();
        self.pending
            .record_root_state(
                &activation.effective_id,
                validated.root.clone(),
                validated.state,
            )
            .expect("validated root state is unique");
        self.pending
            .notices
            .extend(validated.notices.into_iter().map(|notice| StoredNotice {
                activation: activation.effective_id.clone(),
                stage: "infer-projects".into(),
                notice,
            }));
        for (key, value) in validated.new_identities {
            self.identity_claims.insert(key, value);
        }
        self.claim_count += validated.published_claims.len();
        if !validated.published_claims.is_empty() {
            let stored: Vec<StoredClaim> = validated
                .published_claims
                .into_iter()
                .map(|claim| StoredClaim {
                    activation: activation.effective_id.clone(),
                    root: validated.root.clone(),
                    claim,
                })
                .collect();
            self.pending.claims.extend(stored.clone());
            self.producer_claims
                .entry(activation.effective_id.clone())
                .or_default()
                .extend(stored);
        }
        match validated.outcome {
            InferenceOutcome::Accepted { project } => {
                self.accepted
                    .entry(activation.effective_id.clone())
                    .or_default()
                    .insert(validated.root.clone(), *project);
                self.dispositions
                    .mark_accepted(&activation.effective_id, validated.root);
            }
            InferenceOutcome::Declined {} => {
                self.declined_outputs
                    .entry(activation.effective_id.clone())
                    .or_default()
                    .insert(validated.root.clone());
                self.dispositions
                    .mark_declined(&activation.effective_id, validated.root);
            }
        }
    }

    fn apply_result(
        &mut self,
        activation: &Activation,
        result: InferProjectsResult,
    ) -> Result<(), StageError> {
        let validated = self.validate_result(activation, result)?;
        self.commit_validated(activation, validated);
        Ok(())
    }
}

#[derive(Default)]
struct ResolutionStageState {
    pending: PendingCommit,
    notice_count: usize,
}

struct ValidatedResolutionResult {
    root: ProjectRootId,
    state: omni_plugin::StateUpdate,
    notices: Vec<omni_plugin::Notice>,
    targets: Vec<ProjectRootId>,
}

impl ResolutionStageState {
    fn validate_result(
        &self,
        activation: &str,
        result: omni_plugin::ResolveDependenciesResult,
    ) -> Result<ValidatedResolutionResult, StageError> {
        validate_notices(activation, &result.notices)?;
        if self.pending.has_root_state(activation, &result.root) {
            return Err(StageError::DuplicateAssignment {
                activation: activation.to_owned(),
                root: result.root,
            });
        }
        let mut targets = Vec::with_capacity(result.dependencies.len());
        for dependency in result.dependencies {
            let target = ProjectRootId::try_from(
                dependency.project_root.as_str().to_owned(),
            )
            .map_err(|error| StageError::Output {
                activation: activation.to_owned(),
                hook: "resolve-dependencies",
                source: OutputError::InvalidProjectRoot { source: error },
            })?;
            targets.push(target);
        }
        Ok(ValidatedResolutionResult {
            root: result.root,
            state: result.state,
            notices: result.notices,
            targets,
        })
    }

    fn commit_validated(
        &mut self,
        activation: &str,
        validated: ValidatedResolutionResult,
    ) {
        self.notice_count += validated.notices.len();
        self.pending
            .record_root_state(
                activation,
                validated.root.clone(),
                validated.state,
            )
            .expect("validated root state is unique");
        self.pending
            .notices
            .extend(validated.notices.into_iter().map(|notice| StoredNotice {
                activation: activation.to_owned(),
                stage: "resolve-dependencies".into(),
                notice,
            }));
        for target in validated.targets {
            self.pending
                .edges
                .entry(validated.root.clone())
                .or_default()
                .insert(target.clone());
            self.pending
                .edges_by_activation
                .entry((validated.root.clone(), activation.to_owned()))
                .or_default()
                .insert(target);
        }
    }

    fn apply_result(
        &mut self,
        activation: &str,
        result: omni_plugin::ResolveDependenciesResult,
    ) -> Result<(), StageError> {
        let validated = self.validate_result(activation, result)?;
        self.commit_validated(activation, validated);
        Ok(())
    }
}

fn resolve_result_from_record(
    root: &ProjectRootId,
    record: &InferenceRecord,
) -> omni_plugin::ResolveDependenciesResult {
    omni_plugin::ResolveDependenciesResult {
        root: root.clone(),
        dependencies: record.dependencies.clone(),
        state: record.state.clone(),
        notices: record.notices.clone(),
    }
}

#[derive(Default)]
struct FilterStageState {
    pending: PendingCommit,
    declined: BTreeMap<String, BTreeSet<ProjectRootId>>,
    extra_inputs: BTreeMap<(String, ProjectRootId), Vec<InputPath>>,
    notice_count: usize,
}

impl FilterStageState {
    fn validate_result(
        &self,
        activation: &str,
        result: omni_plugin::FilterCandidatesResult,
    ) -> Result<omni_plugin::FilterCandidatesResult, StageError> {
        validate_notices(activation, &result.notices)?;
        if self.pending.has_root_state(activation, &result.root) {
            return Err(StageError::DuplicateAssignment {
                activation: activation.to_owned(),
                root: result.root,
            });
        }
        Ok(result)
    }

    fn commit_validated(
        &mut self,
        activation: &str,
        result: omni_plugin::FilterCandidatesResult,
    ) {
        self.notice_count += result.notices.len();
        self.pending
            .record_root_state(activation, result.root.clone(), result.state)
            .expect("validated root state is unique");
        self.pending
            .notices
            .extend(result.notices.into_iter().map(|notice| StoredNotice {
                activation: activation.to_owned(),
                stage: "filter-candidates".into(),
                notice,
            }));
        if !result.extra_inputs.is_empty() {
            self.extra_inputs.insert(
                (activation.to_owned(), result.root.clone()),
                result.extra_inputs,
            );
        }
        if result.disposition == CandidateDisposition::Declined {
            self.declined
                .entry(activation.to_owned())
                .or_default()
                .insert(result.root);
        }
    }

    fn apply_result(
        &mut self,
        activation: &str,
        result: omni_plugin::FilterCandidatesResult,
    ) -> Result<(), StageError> {
        let validated = self.validate_result(activation, result)?;
        self.commit_validated(activation, validated);
        Ok(())
    }
}

fn on_workspace_result_from_record(
    record: &InferenceRecord,
) -> OnWorkspaceResult {
    OnWorkspaceResult {
        workspace_state: record.state.clone(),
        notices: record.notices.clone(),
    }
}

fn filter_result_from_record(
    root: &ProjectRootId,
    record: &InferenceRecord,
) -> omni_plugin::FilterCandidatesResult {
    let disposition = match &record.outcome {
        CachedOutcome::FilterCandidates { disposition } => *disposition,
        _ => CandidateDisposition::Kept,
    };
    omni_plugin::FilterCandidatesResult {
        root: root.clone(),
        disposition,
        extra_inputs: record.extra_inputs.clone(),
        state: record.state.clone(),
        notices: record.notices.clone(),
    }
}

fn infer_result_from_record(
    root: &ProjectRootId,
    record: &InferenceRecord,
) -> InferProjectsResult {
    let outcome = match &record.outcome {
        CachedOutcome::InferProjects { outcome } => outcome.clone(),
        _ => InferenceOutcome::Declined {},
    };
    InferProjectsResult {
        root: root.clone(),
        outcome,
        state: record.state.clone(),
        claims: record.claims.clone(),
        notices: record.notices.clone(),
    }
}

fn identity_for(
    identities: &BTreeMap<(String, ProjectRootId), String>,
    activation: &Activation,
    root: &ProjectRootId,
) -> Option<String> {
    identities
        .get(&(activation.effective_id.clone(), root.clone()))
        .cloned()
}

fn activation_input_scopes(
    activation: &Activation,
) -> Result<Vec<InputScope>, StageError> {
    let Some(discovery) = &activation.module.discovery else {
        return Ok(Vec::new());
    };
    let include = discovery
        .inputs
        .include
        .iter()
        .map(|pattern| {
            omni_plugin::PathPattern::parse(pattern).map_err(|error| {
                StageError::InvalidParticipation {
                    message: format!(
                        "invalid inference include pattern `{pattern}`: {error}"
                    ),
                }
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let exclude = discovery
        .inputs
        .exclude
        .iter()
        .map(|pattern| {
            omni_plugin::PathPattern::parse(pattern).map_err(|error| {
                StageError::InvalidParticipation {
                    message: format!(
                        "invalid inference exclude pattern `{pattern}`: {error}"
                    ),
                }
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(vec![InputScope { include, exclude }])
}

impl Host {
    pub async fn run_on_workspace_stage(
        &mut self,
    ) -> Result<usize, StageError> {
        let result = self.run_on_workspace_stage_inner().await;
        self.settle_stage(&result);
        result
    }

    pub async fn run_filter_stage(
        &mut self,
        assignments: &Assignments,
    ) -> Result<FilterStageOutcome, StageError> {
        let result = self.run_filter_stage_inner(assignments).await;
        self.settle_stage(&result);
        result
    }

    pub async fn run_inference_stage(
        &mut self,
        assignments: &Assignments,
    ) -> Result<InferenceStageOutcome, StageError> {
        let result = self.run_inference_stage_inner(assignments).await;
        self.settle_stage(&result);
        result
    }

    pub async fn run_resolution_stage(
        &mut self,
        assignments: &Assignments,
    ) -> Result<ResolutionStageOutcome, StageError> {
        let result = self.run_resolution_stage_inner(assignments).await;
        self.settle_stage(&result);
        result
    }

    pub async fn run_observe_stage(
        &mut self,
        subjects: &BTreeMap<String, BTreeSet<ProjectRootId>>,
    ) -> Result<ObserveStageOutcome, StageError> {
        let result = self.run_observe_stage_inner(subjects).await;
        self.settle_stage(&result);
        result
    }

    fn settle_stage<T>(&mut self, result: &Result<T, StageError>) {
        if result.is_err() {
            self.discard_inference_cache();
            self.cache_warnings.clear();
        }
    }
}

/// Marker order is not semantically meaningful, but a plugin may observe it.
/// Canonicalize before both keying and dispatch so the two always agree.
fn normalize_assignments(assignments: &Assignments) -> Assignments {
    let mut out = assignments.clone();
    for roots in out.values_mut() {
        for root in roots {
            root.markers.sort();
            root.markers.dedup();
        }
    }
    out
}

fn hook_label(hook: PluginHook) -> &'static str {
    match hook {
        PluginHook::OnWorkspace => "on-workspace",
        PluginHook::FilterCandidates => "filter-candidates",
        PluginHook::InferProjects => "infer-projects",
        PluginHook::ResolveDependencies => "resolve-dependencies",
        PluginHook::Observe => "observe",
    }
}

fn assignment_roots(
    assignments: &Assignments,
) -> BTreeMap<String, BTreeSet<ProjectRootId>> {
    assignments
        .iter()
        .map(|(activation, roots)| {
            (
                activation.clone(),
                roots.iter().map(|root| root.root.clone()).collect(),
            )
        })
        .collect()
}

fn map_stored_claim(claim: &StoredClaim) -> omni_plugin::RawClaimRow {
    omni_plugin::RawClaimRow {
        publisher_activation: claim.activation.clone(),
        publisher_root: claim.root.clone(),
        claim: claim.claim.clone(),
    }
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_filter_batches<F>(
    handler: Arc<dyn omni_plugin::FilterCandidatesHandler>,
    requests: Vec<(Vec<ProjectRootId>, omni_plugin::FilterCandidatesRequest)>,
    state: omni_plugin::StateSnapshot,
    cancellation: Arc<dyn Cancellation>,
    activation: String,
    concurrency: usize,
    validate: &mut F,
) -> Result<(), StageError>
where
    F: FnMut(
        Vec<ProjectRootId>,
        omni_plugin::FilterCandidatesResponse,
    ) -> Result<(), StageError>,
{
    let futures = requests.into_iter().map(|(batch, request)| {
        let handler = handler.clone();
        let state = state.clone();
        let cancellation = cancellation.clone();
        let activation = activation.clone();
        async move {
            let index = Arc::new(EmptyIndex);
            let context = CandidateContext {
                index: index.as_ref(),
                state: &state,
                cancellation: cancellation.as_ref(),
                owned: Some(OwnedPluginServices {
                    index: Some(index.clone()),
                    cancellation: Some(Arc::clone(&cancellation)),
                    state: Some(Arc::new(state.clone())),
                    ..Default::default()
                }),
            };
            let result = match cancellable(
                cancellation.as_ref(),
                handler.filter_candidates(&context, request),
            )
            .await
            {
                Ok(Ok(response)) => Ok(response),
                Ok(Err(error)) => Err(StageError::Handler {
                    activation: activation.clone(),
                    hook: "filter-candidates",
                    source: error,
                }),
                Err(error) => Err(error),
            };
            (batch, result)
        }
    });
    let mut stream =
        futures::stream::iter(futures).buffered(concurrency.max(1));
    while let Some((batch, result)) = stream.next().await {
        let response = result?;
        validate(batch, response)?;
    }
    Ok(())
}

async fn cancellable<F, T>(
    cancellation: &dyn Cancellation,
    future: F,
) -> Result<T, StageError>
where
    F: Future<Output = T>,
{
    if cancellation.is_cancelled() {
        return Err(StageError::Cancelled);
    }
    futures::pin_mut!(future);
    let cancelled = cancellation.cancelled();
    futures::pin_mut!(cancelled);
    match futures::future::select(future, cancelled).await {
        Either::Left((value, _)) => Ok(value),
        Either::Right(_) => Err(StageError::Cancelled),
    }
}

fn validate_inference_claims(
    activation_id: &str,
    activation: &Activation,
    root: &ProjectRootId,
    claims: &[Claim],
) -> Result<Vec<Claim>, StageError> {
    let mut validated = Vec::with_capacity(claims.len());
    for claim in claims {
        let kind = output_claim_kind(claim);
        let declared: omni_plugin_configurations::ClaimKind = kind.into();
        if !activation.publishes_claims().contains(&declared) {
            return Err(StageError::InvalidOutput {
                activation: activation_id.to_owned(),
                hook: "infer-projects",
                message: format!(
                    "claim kind `{kind:?}` is not in `claims.publishes`"
                ),
            });
        }
        validate_claim(activation_id, claim)?;
        validate_claim_package_system(
            claim,
            &activation.module.package_systems.publishes,
            &activation.canonical_name,
        )
        .map_err(|error| StageError::InvalidOutput {
            activation: activation_id.to_owned(),
            hook: "infer-projects",
            message: error.to_string(),
        })?;
        validated.push(claim.clone());
    }
    validate_claim_owner_set(root, &validated).map_err(|error| {
        StageError::InvalidOutput {
            activation: activation_id.to_owned(),
            hook: "infer-projects",
            message: error.to_string(),
        }
    })?;
    Ok(validated)
}

fn output_claim_kind(claim: &Claim) -> omni_plugin::ClaimKind {
    match claim {
        Claim::PackageIdentity { .. } => {
            omni_plugin::ClaimKind::PackageIdentity
        }
        Claim::WorkspaceMembership { .. } => {
            omni_plugin::ClaimKind::WorkspaceMembership
        }
        Claim::PackageDependency { .. } => {
            omni_plugin::ClaimKind::PackageDependency
        }
    }
}

/// Materialize the prior-contribution view for one consumer/root.
///
/// Only direct bound slots with `read.contributions` participate. A producer
/// that declined the root contributes nothing (an empty vector for that root).
pub fn materialize_prior_contributions(
    graph: &ActivationGraph,
    consumer: &Activation,
    root: &ProjectRootId,
    accepted: &BTreeMap<String, BTreeMap<ProjectRootId, ProjectContribution>>,
    declined: &BTreeMap<String, BTreeSet<ProjectRootId>>,
) -> Result<Vec<omni_plugin::ProducerContribution>, StageError> {
    let mut out = Vec::new();
    let mut bindings: Vec<_> = consumer
        .bindings
        .values()
        .filter(|b| b.read_contributions)
        .collect();
    bindings.sort_by(|a, b| {
        let a_index = graph.position_in_activation_list(&a.producer);
        let b_index = graph.position_in_activation_list(&b.producer);
        a_index.cmp(&b_index).then_with(|| a.slot.cmp(&b.slot))
    });
    for binding in bindings {
        if declined
            .get(&binding.producer)
            .is_some_and(|roots| roots.contains(root))
        {
            continue;
        }
        let Some(contribution) = accepted
            .get(&binding.producer)
            .and_then(|roots| roots.get(root))
        else {
            continue;
        };
        contribution.validate().map_err(|error| {
            StageError::InvalidPriorContribution {
                slot: binding.slot.clone(),
                producer: binding.producer.clone(),
                root: root.clone(),
                message: error.to_string(),
            }
        })?;
        out.push(omni_plugin::ProducerContribution {
            slot: binding.slot.clone(),
            activation: binding.producer.clone(),
            project: contribution.clone(),
        });
    }
    Ok(out)
}

fn validate_inspection(
    activation: &str,
    entries: &[omni_plugin::InspectionEntry],
    subjects: &BTreeSet<ProjectRootId>,
) -> Result<(), StageError> {
    for entry in entries {
        if entry.key.is_empty() {
            return Err(StageError::Output {
                activation: activation.to_owned(),
                hook: "observe",
                source: OutputError::EmptyInspectionKey,
            });
        }
        if let Some(root) = &entry.root
            && !subjects.contains(root)
        {
            return Err(StageError::Output {
                activation: activation.to_owned(),
                hook: "observe",
                source: OutputError::UnauthorizedInspectionRoot {
                    root: root.clone(),
                },
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod identity_gate_tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;
    use omni_cache::inference::{
        CacheCandidate, CacheIoError, CacheScope, InferenceCache,
        LookupRequest, PruneReport, PublishRequest,
    };
    use omni_plugin::{NeverCancelled, ProjectRootId, StateUpdate};

    use super::*;
    use crate::inference_cache::{
        CachedOutcome, EvidenceRecord, EvidenceValidation, InferenceInputs,
        InferenceRecord, InferenceRuntime, InputValidationError,
    };

    #[derive(Default)]
    struct CountingCache {
        lookups: AtomicUsize,
        publishes: AtomicUsize,
    }

    #[async_trait]
    impl InferenceCache for CountingCache {
        async fn lookup(
            &self,
            _request: LookupRequest<'_>,
        ) -> Result<Vec<CacheCandidate>, CacheIoError> {
            self.lookups.fetch_add(1, Ordering::SeqCst);
            Ok(Vec::new())
        }

        async fn publish(
            &self,
            _request: PublishRequest<'_>,
        ) -> Result<(), CacheIoError> {
            self.publishes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        async fn prune(
            &self,
            _scope: Option<&CacheScope>,
        ) -> Result<PruneReport, CacheIoError> {
            Ok(PruneReport::default())
        }

        async fn touch(&self, _scope: &CacheScope) -> Result<(), CacheIoError> {
            Ok(())
        }
    }

    struct Inputs;

    #[async_trait]
    impl InferenceInputs for Inputs {
        fn begin_invocation(
            &self,
            _activation: &str,
            _hook: CachedHook,
            _root: Option<&ProjectRootId>,
        ) {
        }

        fn evidence_for(
            &self,
            _activation: &str,
            _hook: CachedHook,
            _root: Option<&ProjectRootId>,
        ) -> EvidenceRecord {
            EvidenceRecord::default()
        }

        async fn validate_evidence(
            &self,
            _activation: &str,
            _hook: CachedHook,
            _root: Option<&ProjectRootId>,
            _evidence: &EvidenceRecord,
        ) -> Result<EvidenceValidation, InputValidationError> {
            Ok(EvidenceValidation::Unchanged)
        }

        async fn track_validated(
            &self,
            _activation: &str,
            _hook: CachedHook,
            _root: Option<&ProjectRootId>,
            _evidence: &EvidenceRecord,
        ) -> Result<(), InputValidationError> {
            Ok(())
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn real_unreadable_executable_skips_lookup_staging_and_publication() {
        use std::os::unix::fs::PermissionsExt;
        let child =
            std::env::var_os("OMNI_IDENTITY_UNREADABLE_CHILD").is_some();
        if !child {
            let exe = std::env::current_exe().expect("current exe");
            let dir = tempfile::tempdir().expect("tempdir");
            let isolated = dir.path().join("identity-probe");
            std::fs::copy(&exe, &isolated).expect("copy executable");
            std::fs::set_permissions(
                &isolated,
                std::fs::Permissions::from_mode(0o100),
            )
            .expect("chmod copy");
            let root = std::process::Command::new("id")
                .arg("-u")
                .output()
                .map(|output| {
                    String::from_utf8_lossy(&output.stdout).trim() == "0"
                })
                .unwrap_or(false);
            if root {
                // Root ignores mode bits; the failure cannot be caused.
                return;
            }
            assert!(
                std::fs::read(&isolated).is_err(),
                "unprivileged execute-only copy must not be readable"
            );
            let status = std::process::Command::new(&isolated)
                .args([
                    "--exact",
                    "host::identity_gate_tests::real_unreadable_executable_skips_lookup_staging_and_publication",
                    "--nocapture",
                ])
                .env("OMNI_IDENTITY_UNREADABLE_CHILD", "1")
                .status()
                .expect("spawn unreadable child");
            assert!(status.success(), "fresh unreadable process failed");
            return;
        }

        // Fresh child process: current_exe is an execute-only copy, so the
        // real identity read fails and no cached result exists yet.
        assert!(
            !crate::identity::host_build_identity_available(),
            "failed read must initialize availability false"
        );
        let cache = Arc::new(CountingCache::default());
        let runtime = InferenceRuntime {
            cache: cache.clone(),
            inputs: Arc::new(Inputs),
            scope: CacheScope::from_canonical_root(std::path::Path::new("/w")),
        };
        let mut host = Host::start(
            &HostRegistry::new(),
            HostConfig::default(),
            Arc::new(NeverCancelled),
        )
        .expect("starts")
        .with_inference(runtime.clone());
        let records = host
            .cached_records(
                &runtime,
                "identity",
                CachedHook::OnWorkspace,
                "a",
                None,
            )
            .await
            .expect("lookup gate");
        assert!(records.is_empty());
        assert_eq!(cache.lookups.load(Ordering::SeqCst), 0);
        let record = InferenceRecord {
            format: crate::inference_cache::INFERENCE_RECORD_FORMAT_VERSION,
            hook: CachedHook::OnWorkspace,
            activation: "a".into(),
            root: None,
            identity: "identity".into(),
            outcome: CachedOutcome::OnWorkspace {},
            state: StateUpdate::Keep {},
            claims: Vec::new(),
            notices: Vec::new(),
            dependencies: Vec::new(),
            extra_inputs: Vec::new(),
            evidence: EvidenceRecord::default(),
        };
        host.cache_record(record).expect("staging gate");
        assert!(host.provisional_records().is_empty());
        let token = host.accept_pass();
        host.publish_inference_cache(token)
            .await
            .expect("publication gate");
        assert_eq!(cache.publishes.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn unavailable_identity_skips_lookup_staging_and_publication() {
        crate::identity::set_test_identity_available(Some(false));
        let cache = Arc::new(CountingCache::default());
        let runtime = InferenceRuntime {
            cache: cache.clone(),
            inputs: Arc::new(Inputs),
            scope: CacheScope::from_canonical_root(std::path::Path::new("/w")),
        };
        let mut host = Host::start(
            &HostRegistry::new(),
            HostConfig::default(),
            Arc::new(NeverCancelled),
        )
        .expect("starts")
        .with_inference(runtime.clone());
        let records = host
            .cached_records(
                &runtime,
                "identity",
                CachedHook::OnWorkspace,
                "a",
                None,
            )
            .await
            .expect("lookup gate");
        assert!(records.is_empty());
        assert_eq!(cache.lookups.load(Ordering::SeqCst), 0);

        let record = InferenceRecord {
            format: crate::inference_cache::INFERENCE_RECORD_FORMAT_VERSION,
            hook: CachedHook::OnWorkspace,
            activation: "a".into(),
            root: None,
            identity: "identity".into(),
            outcome: CachedOutcome::OnWorkspace {},
            state: StateUpdate::Keep {},
            claims: Vec::new(),
            notices: Vec::new(),
            dependencies: Vec::new(),
            extra_inputs: Vec::new(),
            evidence: EvidenceRecord::default(),
        };
        host.cache_record(record.clone()).expect("staging gate");
        assert!(host.provisional_records().is_empty());

        // Stage one record while identity is available, then fail the gate
        // before accepting/publishing; the token must not write it.
        crate::identity::set_test_identity_available(Some(true));
        host.cache_record(record).expect("staging gate");
        assert_eq!(host.provisional_records().len(), 1);
        crate::identity::set_test_identity_available(Some(false));
        let token = host.accept_pass();
        host.publish_inference_cache(token)
            .await
            .expect("publication gate");
        assert_eq!(cache.publishes.load(Ordering::SeqCst), 0);
        crate::identity::set_test_identity_available(None);
    }
}
