//! Fail-closed behavior when the running executable identity is unavailable.

#![allow(clippy::result_large_err)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use omni_cache::inference::{
    CacheCandidate, CacheIoError, CacheScope, InferenceCache, LookupRequest,
    MemoryInferenceCache, PruneReport, PublishRequest,
};
use omni_plugin::{
    InferProjectsResponse, InferProjectsResult, InferenceOutcome,
    NeverCancelled, ProjectContribution, ProjectRootId,
};
use omni_plugin_host::{
    AssignedRoot, CachedHook, EvidenceRecord, EvidenceValidation, Host,
    HostRegistry, InferenceInputs, InferenceRuntime, InputValidationError,
};
use support::*;

#[derive(Default)]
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

struct CountingCache {
    inner: MemoryInferenceCache,
    lookups: AtomicUsize,
}

#[async_trait]
impl InferenceCache for CountingCache {
    async fn lookup(
        &self,
        request: LookupRequest<'_>,
    ) -> Result<Vec<CacheCandidate>, CacheIoError> {
        self.lookups.fetch_add(1, Ordering::SeqCst);
        self.inner.lookup(request).await
    }

    async fn publish(
        &self,
        request: PublishRequest<'_>,
    ) -> Result<(), CacheIoError> {
        self.inner.publish(request).await
    }

    async fn prune(
        &self,
        scope: Option<&CacheScope>,
    ) -> Result<PruneReport, CacheIoError> {
        self.inner.prune(scope).await
    }

    async fn touch(&self, scope: &CacheScope) -> Result<(), CacheIoError> {
        self.inner.touch(scope).await
    }
}

fn runtime(
    cache: Arc<dyn InferenceCache>,
    scope: CacheScope,
) -> InferenceRuntime {
    InferenceRuntime {
        cache,
        inputs: Arc::new(Inputs),
        scope,
        max_candidates: 4,
        max_body_bytes: 1 << 20,
        max_total_bytes: 4 << 20,
        max_command_lookup_bytes: 64 << 20,
        max_provisional_records: 8,
        max_provisional_bytes: 1 << 20,
    }
}

#[tokio::test]
async fn unavailable_identity_disables_cache_reads_and_writes() {
    omni_plugin_host::identity::set_build_identity_available_for_testing(Some(
        true,
    ));
    let cache = Arc::new(CountingCache {
        inner: MemoryInferenceCache::default(),
        lookups: AtomicUsize::new(0),
    });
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
    registry.register(
        activation(
            "@t/infer",
            module(
                &["infer-projects"],
                &["cargo"],
                &[],
                &["package-identity"],
                &[],
                serde_json::json!({}),
            ),
            Mock::with_infer(handler).handlers(),
        )
        .with_artifact_identity(
            omni_plugin_host::ArtifactIdentity::from_captured(
                b"manifest",
                [("entry.js".to_owned(), b"module".to_vec())],
                "entry.js",
            ),
        ),
    );
    let assignments = || {
        let mut out = std::collections::BTreeMap::new();
        out.insert(
            "@t/infer".to_owned(),
            vec![AssignedRoot {
                root: root("a"),
                markers: Vec::new(),
            }],
        );
        out
    };
    let cache_dyn: Arc<dyn InferenceCache> = cache.clone();
    let mut cold =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(cache_dyn.clone(), scope.clone()));
    cold.run_inference_stage(&assignments())
        .await
        .expect("cold");
    let record = cold.provisional_records()[0].clone();
    let body = record.encode().unwrap();
    let header = record.header(&record.identity, &body);
    cache_dyn
        .publish(PublishRequest {
            scope: &scope,
            lookup_hash: &record.identity,
            header: &header,
            body: &body,
            evidence_paths: &[],
        })
        .await
        .unwrap();
    omni_plugin_host::identity::set_build_identity_available_for_testing(Some(
        false,
    ));
    calls.store(0, Ordering::SeqCst);
    cache.lookups.store(0, Ordering::SeqCst);
    let mut warm =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("starts")
            .with_inference(runtime(cache_dyn.clone(), scope));
    warm.run_inference_stage(&assignments())
        .await
        .expect("warm");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "the root ran live");
    assert_eq!(
        cache.lookups.load(Ordering::SeqCst),
        0,
        "cache reads were skipped"
    );
    assert!(
        warm.provisional_records().is_empty(),
        "cache writes were skipped"
    );
    omni_plugin_host::identity::set_build_identity_available_for_testing(None);
}
