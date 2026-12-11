//! P15 behavioral matrix: host invariants that hold for any tier.
//!
//! Covered elsewhere and cited rather than duplicated:
//!
//! - ordering invariance: `scheduling.rs` (`shuffled_*_scheduling_is_identical`);
//! - denied claim query: `claims.rs`
//!   (`fatal_query_errors_are_recorded_and_subject_detail_is_preserved`);
//! - output cap: `budget_observe.rs`
//!   (`every_hook_response_is_measured_against_max_output_bytes`);
//! - denied input read, with the real input service: `omni_context`
//!   `plugin_discovery::tests::a_denied_plugin_read_is_a_structured_cause`;
//! - the build identity as a fingerprint input:
//!   `identity::tests::build_identity_and_format_versions_are_pinned_inputs`;
//! - negotiation (required and optional): `omni_plugin/tests/negotiation.rs`
//!   (`missing_required_feature_fails`, `optional_module_is_skipped`,
//!   `disjoint_required_ranges_fail`);
//! - observation immutability: `budget_observe.rs`
//!   (`observe_is_read_only_over_frozen_views`).
//!
//! The `ReadDenied` row only proves a handler error fails the stage; real
//! denial is tested in `omni_context`.

#![allow(clippy::result_large_err)]

mod support;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use omni_cache::inference::{
    CacheScope, DiskInferenceCache, InferenceCache, MemoryInferenceCache,
    PublishRequest,
};
use omni_plugin::{
    CandidateContext, CandidateDisposition, CatalogRoot, ErrorKind,
    ExplicitProjectKind, FilterCandidatesHandler, FilterCandidatesRequest,
    FilterCandidatesResponse, FilterCandidatesResult, InferProjectsHandler,
    InferProjectsRequest, InferProjectsResponse, InferProjectsResult,
    InferenceContext, InferenceMode, InferenceOutcome, NeverCancelled,
    ProjectContribution, ProjectDiscoveryError, ProjectDiscoveryHandlers,
    ProjectRootId, ReadRequest, StateUpdate, StateValue,
};
use omni_plugin_host::{
    ActivationRegistration, ArtifactIdentity, AssignedRoot, Assignments,
    BatchConfig, CachedHook, EvidenceRecord, EvidenceValidation, Host,
    HostConfig, HostRegistry, InferenceInputs, InferenceRuntime,
    InputValidationError, StageError, StaticCatalog,
};
use serde_json::json;
use support::*;

fn start(registry: &HostRegistry, config: HostConfig) -> Host {
    Host::start(registry, config, Arc::new(NeverCancelled)).expect("starts")
}

fn registry_of(registrations: Vec<ActivationRegistration>) -> HostRegistry {
    let mut registry = HostRegistry::new();
    registry.extend(registrations);
    registry
}

fn assign(activation: &str, roots: &[&str]) -> Assignments {
    Assignments::from([(
        activation.to_owned(),
        roots
            .iter()
            .map(|value| AssignedRoot {
                root: root(value),
                markers: vec![path("package.json")],
            })
            .collect(),
    )])
}

fn batches(max_roots: usize, max_concurrency: usize) -> HostConfig {
    let mut config = host_config();
    config.batches = BatchConfig {
        max_roots,
        max_bytes: 1 << 20,
        max_concurrency,
    };
    config
}

/// Accepts every root, writes the root name as state, one claim and one notice.
fn stateful_infer(
    calls: Arc<AtomicUsize>,
    batch_sizes: Arc<Mutex<Vec<usize>>>,
) -> Arc<InferFn> {
    Arc::new(move |req: &InferProjectsRequest| {
        calls.fetch_add(req.roots.len(), Ordering::SeqCst);
        batch_sizes.lock().unwrap().push(req.roots.len());
        Ok(InferProjectsResponse {
            results: req
                .roots
                .iter()
                .map(|entry| InferProjectsResult {
                    root: entry.root.clone(),
                    outcome: InferenceOutcome::Accepted {
                        project: Box::new(ProjectContribution::default()),
                    },
                    state: StateUpdate::Replace(StateValue {
                        version: 1,
                        bytes: entry.root.as_str().as_bytes().to_vec(),
                    }),
                    claims: vec![identity_claim(
                        core_system("cargo"),
                        entry.root.as_str(),
                        entry.root.as_str(),
                    )],
                    notices: vec![notice("seen", entry.root.as_str())],
                })
                .collect(),
        })
    })
}

#[tokio::test]
async fn results_do_not_depend_on_the_host_batch_size() {
    let roots = ["a", "b", "c", "d", "e"];
    let mut reference = None;
    let mut observed_batch_sizes = Vec::new();
    for max_roots in [1usize, 2, 3, 5, 64] {
        let sizes = Arc::new(Mutex::new(Vec::new()));
        let registration = infer_activation(
            "@t/a",
            stateful_infer(Arc::new(AtomicUsize::new(0)), sizes.clone()),
        );
        let mut host =
            start(&registry_of(vec![registration]), batches(max_roots, 1));
        let outcome = host
            .run_inference_stage(&assign("@t/a", &roots))
            .await
            .expect("inference");
        let largest = *sizes.lock().unwrap().iter().max().unwrap();
        assert!(largest <= max_roots, "batch of {largest} > {max_roots}");
        observed_batch_sizes.push(largest);
        let snapshot = (outcome, host.committed().clone());
        match &reference {
            None => reference = Some(snapshot),
            Some(first) => {
                assert_eq!(first, &snapshot, "max_roots = {max_roots}")
            }
        }
    }
    assert_eq!(observed_batch_sizes, vec![1, 2, 3, 5, 5]);
}

struct ConcurrentFilter {
    in_flight: AtomicUsize,
    peak: AtomicUsize,
}

#[async_trait]
impl FilterCandidatesHandler for ConcurrentFilter {
    async fn filter_candidates(
        &self,
        _ctx: &CandidateContext<'_>,
        req: FilterCandidatesRequest,
    ) -> Result<FilterCandidatesResponse, ProjectDiscoveryError> {
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak.fetch_max(now, Ordering::SeqCst);
        for _ in 0..64 {
            tokio::task::yield_now().await;
        }
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        Ok(FilterCandidatesResponse {
            results: req
                .roots
                .iter()
                .map(|entry| FilterCandidatesResult {
                    root: entry.root.clone(),
                    disposition: CandidateDisposition::Kept,
                    extra_inputs: Vec::new(),
                    state: StateUpdate::Replace(StateValue {
                        version: 1,
                        bytes: entry.root.as_str().as_bytes().to_vec(),
                    }),
                    notices: Vec::new(),
                })
                .collect(),
        })
    }
}

#[tokio::test]
async fn parallel_batches_keep_each_batchs_state_independent() {
    let roots = ["a", "b", "c", "d", "e", "f"];
    let mut committed = Vec::new();
    for max_concurrency in [1usize, 4] {
        let handler = Arc::new(ConcurrentFilter {
            in_flight: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
        });
        let registration = activation(
            "@t/f",
            module(&["filter-candidates"], &[], &[], &[], &[], json!({})),
            ProjectDiscoveryHandlers {
                filter_candidates: Some(handler.clone()),
                ..ProjectDiscoveryHandlers::default()
            },
        );
        let mut host = start(
            &registry_of(vec![registration]),
            batches(1, max_concurrency),
        );
        host.run_filter_stage(&assign("@t/f", &roots))
            .await
            .expect("filter");
        let peak = handler.peak.load(Ordering::SeqCst);
        if max_concurrency == 1 {
            assert_eq!(peak, 1);
        } else {
            assert!(peak > 1, "batches ran serially (peak {peak})");
            assert!(peak <= max_concurrency);
        }
        let state = host.committed().state.clone();
        for value in roots {
            let recorded = state.root_state("@t/f", &root(value)).unwrap();
            assert_eq!(recorded.bytes, value.as_bytes());
        }
        committed.push(state);
    }
    assert_eq!(committed[0], committed[1]);
}

#[tokio::test]
async fn reused_handlers_and_fresh_hosts_share_no_state() {
    let seen: Arc<Mutex<Vec<Option<StateValue>>>> =
        Arc::new(Mutex::new(Vec::new()));
    let seen_handler = seen.clone();
    let handler: Arc<InferFn> = Arc::new(move |req| {
        for entry in &req.roots {
            seen_handler.lock().unwrap().push(entry.state.clone());
        }
        stateful_infer(
            Arc::new(AtomicUsize::new(0)),
            Arc::new(Mutex::new(Vec::new())),
        )(req)
    });
    let registration = infer_activation("@t/a", handler);
    let mut results = Vec::new();
    for _ in 0..2 {
        // The same registration (one handler instance) backs both hosts.
        let mut host =
            start(&registry_of(vec![registration.clone()]), host_config());
        let outcome = host
            .run_inference_stage(&assign("@t/a", &["a"]))
            .await
            .expect("inference");
        results.push((outcome, host.committed().clone()));
    }
    assert_eq!(results[0], results[1]);
    assert_eq!(
        seen.lock().unwrap().as_slice(),
        &[None, None],
        "a fresh host never leaks the previous host's state to the handler"
    );
}

#[derive(Default)]
struct ScriptedInputs {
    changes: Mutex<Option<Vec<String>>>,
}

impl ScriptedInputs {
    fn set(&self, changes: Option<Vec<&str>>) {
        *self.changes.lock().unwrap() =
            changes.map(|list| list.into_iter().map(String::from).collect());
    }
}

#[async_trait]
impl InferenceInputs for ScriptedInputs {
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
        Ok(match self.changes.lock().unwrap().clone() {
            None => EvidenceValidation::Unchanged,
            Some(changes) => EvidenceValidation::Changed { changes },
        })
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

fn runtime(
    cache: Arc<dyn InferenceCache>,
    inputs: Arc<ScriptedInputs>,
    scope: CacheScope,
) -> InferenceRuntime {
    InferenceRuntime {
        cache,
        inputs,
        scope,
        max_candidates: 4,
        max_body_bytes: 1 << 20,
        max_total_bytes: 4 << 20,
        max_command_lookup_bytes: 64 << 20,
        max_provisional_records: 8,
        max_provisional_bytes: 1 << 20,
    }
}

fn artifact() -> ArtifactIdentity {
    ArtifactIdentity::from_captured(
        b"manifest",
        [("entry.js".to_owned(), b"module".to_vec())],
        "entry.js",
    )
}

fn counting_registration(
    id: &str,
    options: BTreeMap<String, serde_json::Value>,
    calls: Arc<AtomicUsize>,
) -> ActivationRegistration {
    infer_activation(
        "@t/infer",
        stateful_infer(calls, Arc::new(Mutex::new(Vec::new()))),
    )
    .with_effective_id(id)
    .with_options(options)
    .with_artifact_identity(artifact())
}

async fn publish_all(
    cache: &dyn InferenceCache,
    scope: &CacheScope,
    host: &Host,
    rename_identity: Option<&str>,
) {
    for record in host.provisional_records() {
        let mut record = record.clone();
        if let Some(identity) = rename_identity {
            record.identity = identity.to_owned();
        }
        let body = record.encode().unwrap();
        let header = record.header(&record.identity, &body);
        cache
            .publish(PublishRequest {
                scope,
                lookup_hash: &record.identity,
                header: &header,
                body: &body,
                evidence_paths: &[],
            })
            .await
            .unwrap();
    }
}

/// What differs between the pass that published the record and the pass that
/// looks it up.
struct Variation {
    name: &'static str,
    warm_id: &'static str,
    warm_options: BTreeMap<String, serde_json::Value>,
    warm_markers: Vec<&'static str>,
    evidence_changes: Option<Vec<&'static str>>,
    foreign_build: bool,
    expect_live_calls: usize,
}

fn variation(name: &'static str, expect_live_calls: usize) -> Variation {
    Variation {
        name,
        warm_id: "@t/infer",
        warm_options: BTreeMap::new(),
        warm_markers: vec!["package.json"],
        evidence_changes: None,
        foreign_build: false,
        expect_live_calls,
    }
}

#[tokio::test]
async fn the_cache_invalidation_matrix() {
    let variations = vec![
        variation("unchanged evidence is a hit", 0),
        Variation {
            evidence_changes: Some(vec!["modified: package.json"]),
            ..variation("content edit", 1)
        },
        Variation {
            evidence_changes: Some(vec!["created: tsconfig.json"]),
            ..variation(
                "host reaction to a scripted Changed (created input)",
                1,
            )
        },
        Variation {
            evidence_changes: Some(vec!["deleted: package.json"]),
            ..variation(
                "host reaction to a scripted Changed (deleted input)",
                1,
            )
        },
        Variation {
            warm_markers: vec!["package.json", "Cargo.toml"],
            ..variation("membership (marker set) change", 1)
        },
        Variation {
            warm_options: BTreeMap::from([("flag".into(), json!(true))]),
            ..variation("option change", 1)
        },
        Variation {
            warm_id: "@t/renamed",
            ..variation("activation change", 1)
        },
        Variation {
            foreign_build: true,
            ..variation("foreign build identity misses", 1)
        },
    ];
    for case in variations {
        let cache: Arc<dyn InferenceCache> =
            Arc::new(MemoryInferenceCache::default());
        let inputs = Arc::new(ScriptedInputs::default());
        let scope = CacheScope::from_canonical_root(std::path::Path::new("/w"));
        let calls = Arc::new(AtomicUsize::new(0));

        let cold_registry = registry_of(vec![counting_registration(
            "@t/infer",
            BTreeMap::new(),
            calls.clone(),
        )]);
        let mut cold = start(&cold_registry, host_config()).with_inference(
            runtime(cache.clone(), inputs.clone(), scope.clone()),
        );
        cold.run_inference_stage(&assign("@t/infer", &["a"]))
            .await
            .expect("cold");
        assert_eq!(calls.load(Ordering::SeqCst), 1, "{}", case.name);
        publish_all(
            cache.as_ref(),
            &scope,
            &cold,
            case.foreign_build.then_some("other-build-fingerprint"),
        )
        .await;

        inputs.set(case.evidence_changes.clone());
        calls.store(0, Ordering::SeqCst);
        let warm_registry = registry_of(vec![counting_registration(
            case.warm_id,
            case.warm_options.clone(),
            calls.clone(),
        )]);
        let mut warm = start(&warm_registry, host_config()).with_inference(
            runtime(cache.clone(), inputs.clone(), scope.clone()),
        );
        let mut assignments = assign(case.warm_id, &["a"]);
        for roots in assignments.values_mut() {
            for assigned in roots {
                assigned.markers =
                    case.warm_markers.iter().map(|m| path(m)).collect();
            }
        }
        warm.run_inference_stage(&assignments).await.expect("warm");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            case.expect_live_calls,
            "{}",
            case.name
        );
    }
}

fn resolve_registration(calls: Arc<AtomicUsize>) -> ActivationRegistration {
    let resolve: Arc<ResolveFn> = Arc::new(move |req| {
        calls.fetch_add(req.roots.len(), Ordering::SeqCst);
        omni_plugin::ResolveDependenciesResponse {
            results: req
                .roots
                .iter()
                .map(|entry| omni_plugin::ResolveDependenciesResult {
                    root: entry.root.clone(),
                    dependencies: Vec::new(),
                    state: StateUpdate::Keep {},
                    notices: Vec::new(),
                })
                .collect(),
        }
    });
    let mut module_json =
        module(&["resolve-dependencies"], &[], &[], &[], &[], json!({}));
    module_json["participation"] =
        json!({"mode": "resolution-only", "roots": "all-approved"});
    activation(
        "@t/resolve",
        module_json,
        Mock {
            resolve: Some(resolve),
            ..Mock::default()
        }
        .handlers(),
    )
    .with_artifact_identity(artifact())
}

fn catalog(roots: &[&str]) -> StaticCatalog {
    StaticCatalog {
        roots: roots
            .iter()
            .map(|value| CatalogRoot {
                root: root(value),
                explicit: ExplicitProjectKind::Project,
                inference_mode: InferenceMode::Extend,
                approved_candidate: true,
                accepted_by_self: false,
            })
            .collect(),
    }
}

#[tokio::test]
async fn a_changed_frozen_catalog_invalidates_the_dependent_hook() {
    for (name, warm_catalog, expected) in [
        ("same catalog is a hit", vec!["a"], 0usize),
        ("catalog gained a root", vec!["a", "b"], 1),
        ("catalog lost a root", vec![], 1),
    ] {
        let cache: Arc<dyn InferenceCache> =
            Arc::new(MemoryInferenceCache::default());
        let inputs = Arc::new(ScriptedInputs::default());
        let scope = CacheScope::from_canonical_root(std::path::Path::new("/w"));
        let calls = Arc::new(AtomicUsize::new(0));
        let registry = registry_of(vec![resolve_registration(calls.clone())]);
        let mut assignments = Assignments::new();
        assignments.insert(
            "@t/resolve".into(),
            vec![AssignedRoot {
                root: root("a"),
                markers: Vec::new(),
            }],
        );
        let mut cold = start(&registry, host_config()).with_inference(runtime(
            cache.clone(),
            inputs.clone(),
            scope.clone(),
        ));
        cold.set_explicit_roots(root_set(&["a"]));
        cold.set_catalog(catalog(&["a"]));
        cold.run_resolution_stage(&assignments).await.expect("cold");
        assert_eq!(calls.load(Ordering::SeqCst), 1, "{name}");
        publish_all(cache.as_ref(), &scope, &cold, None).await;

        calls.store(0, Ordering::SeqCst);
        let mut warm = start(&registry, host_config()).with_inference(runtime(
            cache.clone(),
            inputs.clone(),
            scope.clone(),
        ));
        warm.set_explicit_roots(root_set(&["a"]));
        warm.set_catalog(catalog(&warm_catalog));
        warm.run_resolution_stage(&assignments).await.expect("warm");
        assert_eq!(calls.load(Ordering::SeqCst), expected, "{name}");
    }
}

#[tokio::test]
async fn session_state_round_trips_through_the_cache_into_a_fresh_host() {
    let dir = tempfile::tempdir().unwrap();
    let scope = CacheScope::from_canonical_root(dir.path());
    let cache: Arc<dyn InferenceCache> =
        Arc::new(DiskInferenceCache::new(dir.path().join("cache")));
    let inputs = Arc::new(ScriptedInputs::default());
    let calls = Arc::new(AtomicUsize::new(0));
    let registry = registry_of(vec![counting_registration(
        "@t/infer",
        BTreeMap::new(),
        calls.clone(),
    )]);

    let mut cold = start(&registry, host_config()).with_inference(runtime(
        cache.clone(),
        inputs.clone(),
        scope.clone(),
    ));
    cold.run_inference_stage(&assign("@t/infer", &["a", "b"]))
        .await
        .expect("cold");
    let expected_state = cold.committed().state.clone();
    let expected_claims = cold.committed().claims.clone();
    assert!(!expected_state.roots.is_empty());
    let token = cold.accept_pass();
    cold.publish_inference_cache(token).await.expect("publish");
    assert!(cold.cache_warnings().is_empty());
    drop(cold);

    calls.store(0, Ordering::SeqCst);
    let mut warm = start(&registry, host_config())
        .with_inference(runtime(cache, inputs, scope));
    warm.run_inference_stage(&assign("@t/infer", &["a", "b"]))
        .await
        .expect("warm");
    assert_eq!(calls.load(Ordering::SeqCst), 0, "restored, not recomputed");
    assert_eq!(warm.committed().state, expected_state);
    assert_eq!(warm.committed().claims, expected_claims);
}

struct Probe {
    outcome: Mutex<Option<ProjectDiscoveryError>>,
    mode: ProbeMode,
}

#[derive(Clone, Copy)]
enum ProbeMode {
    ReadDenied,
    ClaimQueryDenied,
}

struct DenyingInputs;

#[async_trait]
impl omni_plugin::TrackedInputs for DenyingInputs {
    async fn read(
        &self,
        request: ReadRequest,
    ) -> Result<omni_plugin::ReadObservation, ProjectDiscoveryError> {
        Err(ProjectDiscoveryError {
            kind: ErrorKind::ReadDenied,
            message: format!("denied: {}", request.path),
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
        Ok(false)
    }
}

#[async_trait]
impl InferProjectsHandler for Probe {
    async fn infer_projects(
        &self,
        ctx: &InferenceContext<'_>,
        req: InferProjectsRequest,
    ) -> Result<InferProjectsResponse, ProjectDiscoveryError> {
        let failure = match self.mode {
            ProbeMode::ReadDenied => ctx
                .inputs
                .read(ReadRequest {
                    root: req.roots[0].root.clone(),
                    path: omni_plugin::InputPath::parse("@project/secret.txt")
                        .expect("input path"),
                })
                .await
                .err(),
            ProbeMode::ClaimQueryDenied => ctx
                .claims
                .claims(query_request(vec![claim_query(
                    omni_plugin::ClaimScope::Slot {
                        slot: "unbound".into(),
                    },
                    10,
                )]))
                .await
                .err(),
        };
        let error = failure.expect("the probe must be denied");
        *self.outcome.lock().unwrap() = Some(error.clone());
        Err(error)
    }
}

#[tokio::test]
async fn permission_negatives_fail_the_stage_and_commit_nothing() {
    for (mode, kind) in [
        (ProbeMode::ReadDenied, ErrorKind::ReadDenied),
        (ProbeMode::ClaimQueryDenied, ErrorKind::ClaimAccessDenied),
    ] {
        let probe = Arc::new(Probe {
            outcome: Mutex::new(None),
            mode,
        });
        let registration = activation(
            "@t/probe",
            module(
                &["infer-projects"],
                &["cargo"],
                &[],
                &["package-identity"],
                &[],
                json!({}),
            ),
            ProjectDiscoveryHandlers {
                infer_projects: Some(probe.clone()),
                ..ProjectDiscoveryHandlers::default()
            },
        );
        let mut host = start(&registry_of(vec![registration]), host_config())
            .with_tracked_inputs(Arc::new(DenyingInputs));
        let result =
            host.run_inference_stage(&assign("@t/probe", &["a"])).await;
        assert!(result.is_err());
        let recorded = probe.outcome.lock().unwrap().clone().unwrap();
        assert_eq!(recorded.kind, kind);
        match result.unwrap_err() {
            StageError::Handler { source, .. } => {
                assert_eq!(source.kind, kind)
            }
            StageError::Query { .. } => {
                assert_eq!(kind, ErrorKind::ClaimAccessDenied)
            }
            other => panic!("unexpected stage error: {other:?}"),
        }
        assert!(host.committed().claims.is_empty());
        assert!(host.committed().state.roots.is_empty());
        assert!(host.committed().notices.is_empty());
    }
}
