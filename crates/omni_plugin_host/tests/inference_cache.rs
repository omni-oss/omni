//! P07 inference-cache hit path: mixed batches, independent roots, invalidation.

#![allow(clippy::result_large_err)]

mod support;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use omni_cache::inference::{
    CacheScope, InferenceCache, MemoryInferenceCache, PublishRequest,
};
use omni_plugin::{
    InferProjectsResponse, InferProjectsResult, InferenceOutcome,
    NeverCancelled, ProjectContribution, ProjectRootId,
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
        _evidence: &EvidenceRecord,
    ) -> Result<EvidenceValidation, InputValidationError> {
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
        _evidence: &EvidenceRecord,
    ) -> Result<(), InputValidationError> {
        Ok(())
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
                        outcome: InferenceOutcome::Declined {},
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
