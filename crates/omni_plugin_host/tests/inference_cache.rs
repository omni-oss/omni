//! P07 inference-cache hit path: mixed batches, independent roots, invalidation.

#![allow(clippy::result_large_err)]

mod support;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use omni_cache::inference::{
    CacheScope, DiskInferenceCache, InferenceCache, MemoryInferenceCache,
    PublishRequest,
};
use omni_plugin::{
    InferProjectsResponse, InferProjectsResult, InferenceOutcome, InputPath,
    NeverCancelled, ProjectContribution, ProjectDiscoveryHandlers,
    ProjectRootId,
};
use omni_plugin_host::{
    ActivationRegistration, AssignedRoot, Assignments, CachedHook,
    EvidenceRecord, EvidenceValidation, Host, HostRegistry, InferenceInputs,
    InferenceRuntime, InputValidationError,
};
use serde_json::json;
use support::*;

#[derive(Default)]
struct FakeInputs {
    valid: AtomicBool,
    cancelled: AtomicBool,
    track_fails: AtomicBool,
}

impl FakeInputs {
    fn valid() -> Arc<Self> {
        let inputs = Self::default();
        inputs.valid.store(true, Ordering::SeqCst);
        Arc::new(inputs)
    }
}

#[async_trait]
impl InferenceInputs for FakeInputs {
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
        if self.cancelled.load(Ordering::SeqCst) {
            return Err(InputValidationError::Cancelled);
        }
        if self.valid.load(Ordering::SeqCst) {
            Ok(EvidenceValidation::Unchanged)
        } else {
            Ok(EvidenceValidation::Changed {
                changes: vec!["package.json".into()],
            })
        }
    }

    async fn track_validated(
        &self,
        _activation: &str,
        _hook: CachedHook,
        _root: Option<&ProjectRootId>,
        _evidence: &EvidenceRecord,
    ) -> Result<(), InputValidationError> {
        if self.track_fails.load(Ordering::SeqCst) {
            return Err(InputValidationError::Unavailable("track".into()));
        }
        Ok(())
    }
}

struct CountingCache {
    inner: DiskInferenceCache,
    lookups: AtomicUsize,
}

impl CountingCache {
    fn new(inner: DiskInferenceCache) -> Self {
        Self {
            inner,
            lookups: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl InferenceCache for CountingCache {
    async fn lookup(
        &self,
        request: omni_cache::inference::LookupRequest<'_>,
    ) -> Result<
        Vec<omni_cache::inference::CacheCandidate>,
        omni_cache::inference::CacheIoError,
    > {
        self.lookups.fetch_add(1, Ordering::SeqCst);
        self.inner.lookup(request).await
    }

    async fn publish(
        &self,
        request: PublishRequest<'_>,
    ) -> Result<(), omni_cache::inference::CacheIoError> {
        self.inner.publish(request).await
    }

    async fn prune(
        &self,
        scope: Option<&CacheScope>,
    ) -> Result<
        omni_cache::inference::PruneReport,
        omni_cache::inference::CacheIoError,
    > {
        self.inner.prune(scope).await
    }

    async fn touch(
        &self,
        scope: &CacheScope,
    ) -> Result<(), omni_cache::inference::CacheIoError> {
        self.inner.touch(scope).await
    }
}

fn runtime(
    cache: Arc<dyn InferenceCache>,
    inputs: Arc<FakeInputs>,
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

fn cached_activation(handler: Arc<InferFn>) -> ActivationRegistration {
    activation(
        "@t/infer",
        module(
            &["infer-projects"],
            &["cargo"],
            &[],
            &["package-identity"],
            &[],
            json!({}),
        ),
        Mock::with_infer(handler).handlers(),
    )
    .with_artifact_identity(
        omni_plugin_host::ArtifactIdentity::from_captured(
            b"manifest",
            [("entry.js".to_owned(), b"module".to_vec())],
            "entry.js",
        ),
    )
}

fn assignments(roots: &[&str]) -> Assignments {
    let mut out: Assignments = BTreeMap::new();
    for root in roots {
        out.entry("@t/infer".to_owned())
            .or_default()
            .push(AssignedRoot {
                root: root_id(root),
                markers: vec![path("package.json")],
            });
    }
    out
}

fn root_id(value: &str) -> ProjectRootId {
    ProjectRootId::try_from(value.to_owned()).unwrap()
}

async fn publish_record(
    cache: &dyn InferenceCache,
    scope: &CacheScope,
    record: &omni_plugin_host::InferenceRecord,
) {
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

#[tokio::test]
async fn warm_rerun_reuses_the_record_and_mixed_batches_run_only_misses() {
    let cache = Arc::new(MemoryInferenceCache::default());
    let inputs = FakeInputs::valid();
    let scope = CacheScope::from_canonical_root(std::path::Path::new("/w"));
    let calls = Arc::new(AtomicUsize::new(0));
    let call_count = calls.clone();
    let handler: Arc<InferFn> =
        Arc::new(move |req: &omni_plugin::InferProjectsRequest| {
            call_count.fetch_add(req.roots.len(), Ordering::SeqCst);
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| InferProjectsResult {
                        root: root.root.clone(),
                        outcome: InferenceOutcome::Accepted {
                            project: Box::new(ProjectContribution::default()),
                        },
                        state: omni_plugin::StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    })
                    .collect(),
            })
        });
    let mut registry = HostRegistry::new();
    registry.register(cached_activation(handler));
    let mut cold =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(
                cache.clone(),
                inputs.clone(),
                scope.clone(),
            ));
    let first = cold
        .run_inference_stage(&assignments(&["a", "b"]))
        .await
        .expect("cold");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(first.accepted["@t/infer"].len(), 2);
    let records = cold.provisional_records().to_vec();
    assert_eq!(records.len(), 2);
    // Publish only root a; root b must run live and root a must hit.
    let a = records
        .iter()
        .find(|record| record.root.as_ref() == Some(&root_id("a")))
        .expect("root a record");
    publish_record(cache.as_ref(), &scope, a).await;

    calls.store(0, Ordering::SeqCst);
    let mut warm =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(cache.clone(), inputs, scope.clone()));
    let second = warm
        .run_inference_stage(&assignments(&["a", "b"]))
        .await
        .expect("warm");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "only b runs live");
    assert_eq!(second.accepted["@t/infer"].len(), 2);
    assert_eq!(warm.provisional_records().len(), 1, "only b is republished");
}

#[tokio::test]
async fn dropping_a_staged_host_releases_its_provisional_bytes() {
    let cache = Arc::new(MemoryInferenceCache::default());
    let inputs = FakeInputs::valid();
    let scope = CacheScope::from_canonical_root(std::path::Path::new("/w"));
    let handler: Arc<InferFn> =
        Arc::new(move |req: &omni_plugin::InferProjectsRequest| {
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| InferProjectsResult {
                        root: root.root.clone(),
                        outcome: InferenceOutcome::Accepted {
                            project: Box::new(ProjectContribution::default()),
                        },
                        state: omni_plugin::StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    })
                    .collect(),
            })
        });
    let mut registry = HostRegistry::new();
    registry.register(cached_activation(handler));
    let mut host =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(cache, inputs, scope));
    let budget = host.budget();
    host.run_inference_stage(&assignments(&["a", "b"]))
        .await
        .expect("cold");
    assert!(
        budget.lock().unwrap().retained_bytes() > 0,
        "the records are staged"
    );
    drop(host);
    assert_eq!(
        budget.lock().unwrap().retained_bytes(),
        0,
        "an early return that drops the host releases its staged bytes"
    );
}

#[tokio::test]
async fn attempted_corrupt_reads_consume_the_multi_root_lookup_allowance() {
    let tmp = tempfile::tempdir().unwrap();
    let counting =
        Arc::new(CountingCache::new(DiskInferenceCache::new(tmp.path())));
    let cache: Arc<dyn InferenceCache> = counting.clone();
    let inputs = FakeInputs::valid();
    let scope = CacheScope::from_canonical_root(std::path::Path::new("/w"));
    let calls = Arc::new(AtomicUsize::new(0));
    let call_count = calls.clone();
    let handler: Arc<InferFn> =
        Arc::new(move |req: &omni_plugin::InferProjectsRequest| {
            call_count.fetch_add(req.roots.len(), Ordering::SeqCst);
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| InferProjectsResult {
                        root: root.root.clone(),
                        outcome: InferenceOutcome::Accepted {
                            project: Box::new(ProjectContribution::default()),
                        },
                        state: omni_plugin::StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    })
                    .collect(),
            })
        });
    let mut registry = HostRegistry::new();
    registry.register(cached_activation(handler));
    let mut cold =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(
                cache.clone(),
                inputs.clone(),
                scope.clone(),
            ));
    cold.run_inference_stage(&assignments(&["a", "b"]))
        .await
        .expect("cold");
    let records = cold.provisional_records().to_vec();
    let record_a = records
        .iter()
        .find(|record| record.root.as_ref() == Some(&root_id("a")))
        .expect("root a record");
    for record in &records {
        publish_record(cache.as_ref(), &scope, record).await;
    }
    let body_len = record_a.encode().unwrap().len() as u64;
    // Corrupt root a's body so the store reads and discards it while still
    // counting the attempted bytes.
    let records_dir = tmp
        .path()
        .join(".inference/v1")
        .join(scope.as_str())
        .join("records");
    'corrupt: for bucket in std::fs::read_dir(&records_dir).unwrap() {
        for entry in std::fs::read_dir(bucket.unwrap().path()).unwrap() {
            let entry = entry.unwrap().path();
            let header = std::fs::read(entry.join("header.json")).unwrap();
            if String::from_utf8_lossy(&header).contains(&record_a.identity) {
                std::fs::write(entry.join("record.json"), b"corrupt").unwrap();
                break 'corrupt;
            }
        }
    }

    let mut warm_runtime = runtime(cache, inputs, scope);
    warm_runtime.max_command_lookup_bytes = body_len;
    counting.lookups.store(0, Ordering::SeqCst);
    calls.store(0, Ordering::SeqCst);
    let mut warm =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(warm_runtime);
    warm.run_inference_stage(&assignments(&["a", "b"]))
        .await
        .expect("stage");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "a's corrupt read exhausted the command allowance, so b also ran live"
    );
    assert_eq!(
        counting.lookups.load(Ordering::SeqCst),
        1,
        "root b's store lookup was skipped after the allowance was exhausted"
    );
}

#[tokio::test]
async fn a_validated_candidate_that_fails_tracking_is_a_miss_not_a_hit() {
    let cache = Arc::new(MemoryInferenceCache::default());
    let inputs = FakeInputs::valid();
    let scope = CacheScope::from_canonical_root(std::path::Path::new("/w"));
    let calls = Arc::new(AtomicUsize::new(0));
    let call_count = calls.clone();
    let handler: Arc<InferFn> =
        Arc::new(move |req: &omni_plugin::InferProjectsRequest| {
            call_count.fetch_add(req.roots.len(), Ordering::SeqCst);
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| InferProjectsResult {
                        root: root.root.clone(),
                        outcome: InferenceOutcome::Accepted {
                            project: Box::new(ProjectContribution::default()),
                        },
                        state: omni_plugin::StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    })
                    .collect(),
            })
        });
    let mut registry = HostRegistry::new();
    registry.register(cached_activation(handler));
    let mut cold =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(
                cache.clone(),
                inputs.clone(),
                scope.clone(),
            ));
    cold.run_inference_stage(&assignments(&["a"]))
        .await
        .expect("cold");
    for record in cold.provisional_records().to_vec() {
        publish_record(cache.as_ref(), &scope, &record).await;
    }

    let failing = FakeInputs::valid();
    failing.track_fails.store(true, Ordering::SeqCst);
    calls.store(0, Ordering::SeqCst);
    let mut warm =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(cache, failing, scope));
    warm.run_inference_stage(&assignments(&["a"]))
        .await
        .expect("the root runs live after the rejected candidate");
    let metrics = warm.metrics();
    assert_eq!(
        metrics.inference_hits, 0,
        "an unapplied candidate is no hit"
    );
    assert!(metrics.inference_misses > 0, "it counts as a miss");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "the root ran live");
}

#[tokio::test]
async fn a_hit_does_not_charge_candidates_it_never_applies() {
    let cache = Arc::new(MemoryInferenceCache::default());
    let inputs = FakeInputs::valid();
    let scope = CacheScope::from_canonical_root(std::path::Path::new("/w"));
    let calls = Arc::new(AtomicUsize::new(0));
    let call_count = calls.clone();
    let handler: Arc<InferFn> =
        Arc::new(move |req: &omni_plugin::InferProjectsRequest| {
            call_count.fetch_add(req.roots.len(), Ordering::SeqCst);
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| InferProjectsResult {
                        root: root.root.clone(),
                        outcome: InferenceOutcome::Accepted {
                            project: Box::new(ProjectContribution::default()),
                        },
                        state: omni_plugin::StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    })
                    .collect(),
            })
        });
    let mut registry = HostRegistry::new();
    registry.register(cached_activation(handler));
    let mut config = host_config();
    config.budgets = omni_plugin_host::BudgetConfig::new(8, 100_000, 64, 8);
    let mut cold = Host::start(&registry, config, Arc::new(NeverCancelled))
        .expect("starts")
        .with_inference(runtime(cache.clone(), inputs.clone(), scope.clone()));
    cold.run_inference_stage(&assignments(&["a", "b"]))
        .await
        .expect("cold");
    let records = cold.provisional_records().to_vec();
    let record = records
        .iter()
        .find(|record| record.root.as_ref() == Some(&root_id("a")))
        .expect("root a record")
        .clone();
    let record_b = records
        .iter()
        .find(|record| record.root.as_ref() == Some(&root_id("b")))
        .expect("root b record");
    publish_record(cache.as_ref(), &scope, record_b).await;
    for extra in (0..8).rev() {
        let mut candidate = record.clone();
        for index in 0..=extra {
            candidate.evidence.push(
                format!("extra-{index}.txt"),
                omni_plugin_host::ObservationRecord::Missing,
            );
        }
        publish_record(cache.as_ref(), &scope, &candidate).await;
    }

    let mut config = host_config();
    config.budgets = omni_plugin_host::BudgetConfig::new(8, 100_000, 64, 8);
    calls.store(0, Ordering::SeqCst);
    let mut warm = Host::start(&registry, config, Arc::new(NeverCancelled))
        .expect("starts")
        .with_inference(runtime(cache, inputs, scope));
    warm.run_inference_stage(&assignments(&["a", "b"]))
        .await
        .expect("the first hit must leave budget for the next budgeted root");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "both roots hit; the unused alternatives were not charged"
    );
}

#[tokio::test]
async fn changed_evidence_makes_the_root_run_live() {
    let cache = Arc::new(MemoryInferenceCache::default());
    let inputs = FakeInputs::valid();
    let scope = CacheScope::from_canonical_root(std::path::Path::new("/w"));
    let calls = Arc::new(AtomicUsize::new(0));
    let call_count = calls.clone();
    let handler: Arc<InferFn> =
        Arc::new(move |req: &omni_plugin::InferProjectsRequest| {
            call_count.fetch_add(req.roots.len(), Ordering::SeqCst);
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| InferProjectsResult {
                        root: root.root.clone(),
                        outcome: InferenceOutcome::Accepted {
                            project: Box::new(ProjectContribution::default()),
                        },
                        state: omni_plugin::StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    })
                    .collect(),
            })
        });
    let mut registry = HostRegistry::new();
    registry.register(cached_activation(handler));
    let mut cold =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(
                cache.clone(),
                inputs.clone(),
                scope.clone(),
            ));
    cold.run_inference_stage(&assignments(&["a"]))
        .await
        .expect("cold");
    let record = cold.provisional_records()[0].clone();
    publish_record(cache.as_ref(), &scope, &record).await;

    inputs.valid.store(false, Ordering::SeqCst);
    calls.store(0, Ordering::SeqCst);
    let mut warm =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(cache.clone(), inputs, scope));
    warm.run_inference_stage(&assignments(&["a"]))
        .await
        .expect("warm");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "changed evidence is a miss"
    );
}

fn artifact_activation(
    name: &str,
    module: serde_json::Value,
    handlers: ProjectDiscoveryHandlers,
) -> ActivationRegistration {
    activation(name, module, handlers).with_artifact_identity(
        omni_plugin_host::ArtifactIdentity::from_captured(
            b"manifest",
            [("entry.js".to_owned(), b"module".to_vec())],
            "entry.js",
        ),
    )
}

#[tokio::test]
async fn filter_hits_restore_disposition_and_extra_inputs() {
    let calls = Arc::new(AtomicUsize::new(0));
    let call_count = calls.clone();
    let filter: Arc<FilterFn> = Arc::new(move |req| {
        call_count.fetch_add(req.roots.len(), Ordering::SeqCst);
        omni_plugin::FilterCandidatesResponse {
            results: req
                .roots
                .iter()
                .map(|root| omni_plugin::FilterCandidatesResult {
                    root: root.root.clone(),
                    disposition: omni_plugin::CandidateDisposition::Declined,
                    extra_inputs: vec![
                        InputPath::parse("@project/package.json").unwrap(),
                    ],
                    state: omni_plugin::StateUpdate::Keep {},
                    notices: Vec::new(),
                })
                .collect(),
        }
    });
    let registration = artifact_activation(
        "@t/filter",
        module(&["filter-candidates"], &[], &[], &[], &[], json!({})),
        Mock::with_filter(filter).handlers(),
    );
    let mut registry = HostRegistry::new();
    registry.register(registration);
    let cache = Arc::new(MemoryInferenceCache::default());
    let inputs = FakeInputs::valid();
    let scope = CacheScope::from_canonical_root(std::path::Path::new("/w"));
    let mut cold =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(
                cache.clone(),
                inputs.clone(),
                scope.clone(),
            ));
    let mut assignments: Assignments = BTreeMap::new();
    assignments.insert(
        "@t/filter".into(),
        vec![AssignedRoot {
            root: root_id("a"),
            markers: vec![path("package.json")],
        }],
    );
    let first = cold.run_filter_stage(&assignments).await.expect("cold");
    assert!(first.declined["@t/filter"].contains(&root_id("a")));
    assert_eq!(
        cold.filter_extra_inputs("@t/filter", &root_id("a")),
        &[InputPath::parse("@project/package.json").unwrap()]
    );
    publish_record(cache.as_ref(), &scope, &cold.provisional_records()[0])
        .await;

    calls.store(0, Ordering::SeqCst);
    let mut warm =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(cache, inputs, scope));
    let second = warm.run_filter_stage(&assignments).await.expect("warm");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(second.declined["@t/filter"].contains(&root_id("a")));
    assert_eq!(
        warm.filter_extra_inputs("@t/filter", &root_id("a")),
        &[InputPath::parse("@project/package.json").unwrap()]
    );
}

#[tokio::test]
async fn resolution_hits_restore_edges() {
    let calls = Arc::new(AtomicUsize::new(0));
    let call_count = calls.clone();
    let resolve: Arc<ResolveFn> = Arc::new(move |req| {
        call_count.fetch_add(req.roots.len(), Ordering::SeqCst);
        omni_plugin::ResolveDependenciesResponse {
            results: req
                .roots
                .iter()
                .map(|root| omni_plugin::ResolveDependenciesResult {
                    root: root.root.clone(),
                    dependencies: vec![omni_plugin::RootRef {
                        project_root: path("b"),
                    }],
                    state: omni_plugin::StateUpdate::Keep {},
                    notices: Vec::new(),
                })
                .collect(),
        }
    });
    let mut resolve_module =
        module(&["resolve-dependencies"], &[], &[], &[], &[], json!({}));
    resolve_module["participation"] = json!({
        "mode": "resolution-only",
        "roots": "all-approved"
    });
    let registration = artifact_activation(
        "@t/resolve",
        resolve_module,
        Mock {
            resolve: Some(resolve),
            ..Mock::default()
        }
        .handlers(),
    );
    let mut registry = HostRegistry::new();
    registry.register(registration);
    let cache = Arc::new(MemoryInferenceCache::default());
    let inputs = FakeInputs::valid();
    let scope = CacheScope::from_canonical_root(std::path::Path::new("/w"));
    let mut assignments: Assignments = BTreeMap::new();
    assignments.insert(
        "@t/resolve".into(),
        vec![AssignedRoot {
            root: root_id("a"),
            markers: Vec::new(),
        }],
    );
    let mut cold =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(
                cache.clone(),
                inputs.clone(),
                scope.clone(),
            ));
    cold.set_explicit_roots([root_id("a")].into_iter().collect());
    let first = cold.run_resolution_stage(&assignments).await.expect("cold");
    assert!(first.resolved[&root_id("a")].contains(&root_id("b")));
    publish_record(cache.as_ref(), &scope, &cold.provisional_records()[0])
        .await;

    calls.store(0, Ordering::SeqCst);
    let mut warm =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(cache, inputs, scope));
    warm.set_explicit_roots([root_id("a")].into_iter().collect());
    let second = warm.run_resolution_stage(&assignments).await.expect("warm");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(second.resolved[&root_id("a")].contains(&root_id("b")));
}

#[tokio::test]
async fn on_workspace_hits_restore_workspace_state() {
    let calls = Arc::new(AtomicUsize::new(0));
    let call_count = calls.clone();
    let workspace: Arc<WorkspaceFn> = Arc::new(move |_req| {
        call_count.fetch_add(1, Ordering::SeqCst);
        omni_plugin::OnWorkspaceResult {
            workspace_state: omni_plugin::StateUpdate::Replace(
                omni_plugin::StateValue {
                    version: 1,
                    bytes: vec![7],
                },
            ),
            notices: Vec::new(),
        }
    });
    let registration = artifact_activation(
        "@t/workspace",
        module(&["on-workspace"], &[], &[], &[], &[], json!({})),
        Mock {
            workspace: Some(workspace),
            ..Mock::default()
        }
        .handlers(),
    );
    let mut registry = HostRegistry::new();
    registry.register(registration);
    let cache = Arc::new(MemoryInferenceCache::default());
    let inputs = FakeInputs::valid();
    let scope = CacheScope::from_canonical_root(std::path::Path::new("/w"));
    let mut cold =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(
                cache.clone(),
                inputs.clone(),
                scope.clone(),
            ));
    cold.run_on_workspace_stage().await.expect("cold");
    assert_eq!(
        cold.committed().state.workspace,
        Some(omni_plugin::StateValue {
            version: 1,
            bytes: vec![7]
        })
    );
    publish_record(cache.as_ref(), &scope, &cold.provisional_records()[0])
        .await;

    calls.store(0, Ordering::SeqCst);
    let mut warm =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(cache, inputs, scope));
    warm.run_on_workspace_stage().await.expect("warm");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        warm.committed().state.workspace,
        Some(omni_plugin::StateValue {
            version: 1,
            bytes: vec![7]
        })
    );
}

#[derive(Default)]
struct FailingCache;

#[async_trait]
impl InferenceCache for FailingCache {
    async fn lookup(
        &self,
        _request: omni_cache::inference::LookupRequest<'_>,
    ) -> Result<
        Vec<omni_cache::inference::CacheCandidate>,
        omni_cache::inference::CacheIoError,
    > {
        Ok(Vec::new())
    }

    async fn publish(
        &self,
        _request: PublishRequest<'_>,
    ) -> Result<(), omni_cache::inference::CacheIoError> {
        Err(omni_cache::inference::CacheIoError::InvalidRequest(
            "disk full".into(),
        ))
    }

    async fn prune(
        &self,
        _scope: Option<&CacheScope>,
    ) -> Result<
        omni_cache::inference::PruneReport,
        omni_cache::inference::CacheIoError,
    > {
        Ok(Default::default())
    }

    async fn touch(
        &self,
        _scope: &CacheScope,
    ) -> Result<(), omni_cache::inference::CacheIoError> {
        Ok(())
    }
}

#[tokio::test]
async fn rejected_pass_publishes_nothing_and_discard_is_clean() {
    let cache = Arc::new(MemoryInferenceCache::default());
    let inputs = FakeInputs::valid();
    let scope = CacheScope::from_canonical_root(std::path::Path::new("/w"));
    let handler: Arc<InferFn> =
        Arc::new(|req: &omni_plugin::InferProjectsRequest| {
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| InferProjectsResult {
                        root: root.root.clone(),
                        outcome: InferenceOutcome::Accepted {
                            project: Box::new(ProjectContribution::default()),
                        },
                        state: omni_plugin::StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    })
                    .collect(),
            })
        });
    let mut registry = HostRegistry::new();
    registry.register(cached_activation(handler));
    let mut host =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(cache.clone(), inputs, scope));
    host.run_inference_stage(&assignments(&["a"]))
        .await
        .expect("stage");
    assert_eq!(host.provisional_records().len(), 1);
    host.discard_inference_cache();
    assert!(host.provisional_records().is_empty());
    assert!(cache.published_keys().is_empty());
}

#[tokio::test]
async fn cache_write_failure_is_a_bounded_warning_not_a_pass_failure() {
    let cache: Arc<dyn InferenceCache> = Arc::new(FailingCache);
    let inputs = FakeInputs::valid();
    let scope = CacheScope::from_canonical_root(std::path::Path::new("/w"));
    let handler: Arc<InferFn> =
        Arc::new(|req: &omni_plugin::InferProjectsRequest| {
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| InferProjectsResult {
                        root: root.root.clone(),
                        outcome: InferenceOutcome::Accepted {
                            project: Box::new(ProjectContribution::default()),
                        },
                        state: omni_plugin::StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    })
                    .collect(),
            })
        });
    let mut registry = HostRegistry::new();
    registry.register(cached_activation(handler));
    let mut host =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(cache, inputs, scope));
    host.run_inference_stage(&assignments(&["a"]))
        .await
        .expect("stage");
    let token = host.accept_pass();
    host.publish_inference_cache(token)
        .await
        .expect("best effort");
    assert!(host.cache_warnings().iter().any(|warning| {
        warning.code == "plugin_host.inference_cache_write_failed"
    }));
}

#[tokio::test]
async fn accepted_pass_publishes_only_after_the_token() {
    let cache = Arc::new(MemoryInferenceCache::default());
    let inputs = FakeInputs::valid();
    let scope = CacheScope::from_canonical_root(std::path::Path::new("/w"));
    let handler: Arc<InferFn> =
        Arc::new(|req: &omni_plugin::InferProjectsRequest| {
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| InferProjectsResult {
                        root: root.root.clone(),
                        outcome: InferenceOutcome::Accepted {
                            project: Box::new(ProjectContribution::default()),
                        },
                        state: omni_plugin::StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    })
                    .collect(),
            })
        });
    let mut registry = HostRegistry::new();
    registry.register(cached_activation(handler));
    let mut host =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(cache.clone(), inputs, scope));
    host.run_inference_stage(&assignments(&["a"]))
        .await
        .expect("stage");
    assert!(cache.published_keys().is_empty());
    let token = host.accept_pass();
    host.publish_inference_cache(token).await.expect("publish");
    assert_eq!(cache.published_keys().len(), 1);
    assert!(host.provisional_records().is_empty());
}

#[tokio::test]
async fn no_permission_profile_disables_caching() {
    let cache = Arc::new(MemoryInferenceCache::default());
    let inputs = FakeInputs::valid();
    let scope = CacheScope::from_canonical_root(std::path::Path::new("/w"));
    let handler: Arc<InferFn> =
        Arc::new(|req: &omni_plugin::InferProjectsRequest| {
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| InferProjectsResult {
                        root: root.root.clone(),
                        outcome: InferenceOutcome::Accepted {
                            project: Box::new(ProjectContribution::default()),
                        },
                        state: omni_plugin::StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    })
                    .collect(),
            })
        });
    let mut registry = HostRegistry::new();
    registry.register(cached_activation(handler));
    let mut config = host_config();
    config.identity.permission_profile = None;
    let mut host = Host::start(&registry, config, Arc::new(NeverCancelled))
        .expect("starts")
        .with_inference(runtime(cache.clone(), inputs, scope));
    host.run_inference_stage(&assignments(&["a"]))
        .await
        .expect("stage");
    assert!(host.provisional_records().is_empty());
    assert!(cache.published_keys().is_empty());
}

#[tokio::test]
async fn lookup_budget_and_cancelled_validation_keep_their_policies() {
    let cache = Arc::new(MemoryInferenceCache::default());
    let inputs = FakeInputs::valid();
    let scope = CacheScope::from_canonical_root(std::path::Path::new("/w"));
    let calls = Arc::new(AtomicUsize::new(0));
    let call_count = calls.clone();
    let handler: Arc<InferFn> =
        Arc::new(move |req: &omni_plugin::InferProjectsRequest| {
            call_count.fetch_add(req.roots.len(), Ordering::SeqCst);
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| InferProjectsResult {
                        root: root.root.clone(),
                        outcome: InferenceOutcome::Accepted {
                            project: Box::new(ProjectContribution::default()),
                        },
                        state: omni_plugin::StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    })
                    .collect(),
            })
        });
    let mut registry = HostRegistry::new();
    registry.register(cached_activation(handler));
    let mut cold =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(
                cache.clone(),
                inputs.clone(),
                scope.clone(),
            ));
    cold.run_inference_stage(&assignments(&["a"]))
        .await
        .expect("cold");
    publish_record(cache.as_ref(), &scope, &cold.provisional_records()[0])
        .await;

    // A lookup byte cap degrades to a live miss, not a failure.
    let mut capped = runtime(cache.clone(), inputs.clone(), scope.clone());
    capped.max_command_lookup_bytes = 0;
    calls.store(0, Ordering::SeqCst);
    let mut warm =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(capped);
    warm.run_inference_stage(&assignments(&["a"]))
        .await
        .expect("budget miss");
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // A cancelled validation is fatal.
    inputs.cancelled.store(true, Ordering::SeqCst);
    let mut cancelled =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(cache, inputs, scope));
    assert!(matches!(
        cancelled.run_inference_stage(&assignments(&["a"])).await,
        Err(omni_plugin_host::StageError::Cancelled)
    ));
}

#[tokio::test]
async fn a_discarded_pass_invalidates_its_publish_token() {
    let cache = Arc::new(MemoryInferenceCache::default());
    let inputs = FakeInputs::valid();
    let scope = CacheScope::from_canonical_root(std::path::Path::new("/w"));
    let handler: Arc<InferFn> =
        Arc::new(|req: &omni_plugin::InferProjectsRequest| {
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| InferProjectsResult {
                        root: root.root.clone(),
                        outcome: InferenceOutcome::Accepted {
                            project: Box::new(ProjectContribution::default()),
                        },
                        state: omni_plugin::StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    })
                    .collect(),
            })
        });
    let mut registry = HostRegistry::new();
    registry.register(cached_activation(handler));
    let mut host =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(cache.clone(), inputs, scope));
    host.run_inference_stage(&assignments(&["a"]))
        .await
        .expect("stage");
    let token = host.accept_pass();
    host.discard_inference_cache();
    assert!(host.publish_inference_cache(token).await.is_err());
    assert!(cache.published_keys().is_empty());
}

#[tokio::test]
async fn unavailable_input_service_never_publishes_empty_evidence() {
    let cache = Arc::new(MemoryInferenceCache::default());
    let runtime = InferenceRuntime {
        cache: cache.clone(),
        inputs: Arc::new(omni_plugin_host::UnavailableInferenceInputs),
        scope: CacheScope::from_canonical_root(std::path::Path::new("/w")),
        max_candidates: 4,
        max_body_bytes: 1 << 20,
        max_total_bytes: 4 << 20,
        max_command_lookup_bytes: 64 << 20,
        max_provisional_records: 8,
        max_provisional_bytes: 1 << 20,
    };
    let handler: Arc<InferFn> =
        Arc::new(|req: &omni_plugin::InferProjectsRequest| {
            Ok(InferProjectsResponse {
                results: req
                    .roots
                    .iter()
                    .map(|root| InferProjectsResult {
                        root: root.root.clone(),
                        outcome: InferenceOutcome::Accepted {
                            project: Box::new(ProjectContribution::default()),
                        },
                        state: omni_plugin::StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    })
                    .collect(),
            })
        });
    let mut registry = HostRegistry::new();
    registry.register(cached_activation(handler));
    let mut host =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime);
    host.run_inference_stage(&assignments(&["a"]))
        .await
        .expect("stage");
    assert!(host.provisional_records().is_empty());
    let token = host.accept_pass();
    host.publish_inference_cache(token).await.expect("publish");
    assert!(cache.published_keys().is_empty());
}
