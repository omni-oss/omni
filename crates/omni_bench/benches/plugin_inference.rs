//! Warm inference-cache hit path (RFC 0024 P08.1 guard).
//!
//! One fixed record is published to the in-memory cache and looked up, then
//! the decoded candidate's captured file evidence is re-validated against the
//! live input view (the warm hit path: lookup, decode and validation).
//! Deterministic counters pin the work per hit (one candidate, the record's
//! bytes attempted, one validation). Before criterion runs, the min per-hit
//! latency over 30x200 lookups is measured and the bench panics when it
//! exceeds a 1 ms bound, so the run fails. On platforms without contained
//! reads the bench reports a skip and exits zero.
#![allow(clippy::disallowed_macros)]

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use criterion::{Criterion, criterion_group, criterion_main};
use omni_cache::inference::{
    CacheScope, InferenceCache, LookupRequest, MemoryInferenceCache,
    PublishRequest,
};
use omni_context::input_view_service::InputViewEvidence;
use omni_input_view::InputError;
use omni_plugin::{InferenceOutcome, ProjectRootId, StateUpdate};
use omni_plugin_host::{
    CachedHook, CachedOutcome, EvidenceRecord, EvidenceValidation,
    InferenceInputs, InferenceRecord, ObservationRecord, PathEvidenceRecord,
    inference_cache::INFERENCE_RECORD_FORMAT_VERSION,
};

const BOUND: Duration = Duration::from_millis(1);
const ROUNDS: usize = 30;
const LOOKUPS_PER_ROUND: usize = 200;
const LOOKUP_HASH: &str = "bench-lookup";

fn plugin_inference(criterion: &mut Criterion) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("tokio runtime");
    let scope = CacheScope::from_canonical_root(Path::new(
        "/omni-bench/plugin-inference",
    ));
    let tmp = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(tmp.path().join("solo")).expect("solo");
    std::fs::write(tmp.path().join("solo/package.json"), b"{}")
        .expect("marker");
    let inputs = match InputViewEvidence::open(tmp.path()) {
        Ok(inputs) => inputs,
        Err(InputError::ContainmentUnsupported) => {
            println!(
                "plugin_inference skipped: contained reads are unsupported on this platform"
            );
            return;
        }
        Err(err) => panic!("input view: {err}"),
    };
    let root = ProjectRootId::new(
        omni_plugin::WorkspacePath::parse("solo").expect("root"),
    );
    let record = InferenceRecord {
        format: INFERENCE_RECORD_FORMAT_VERSION,
        hook: CachedHook::InferProjects,
        activation: "@omni/javascript".into(),
        root: Some(root.clone()),
        identity: "bench-identity".into(),
        outcome: CachedOutcome::InferProjects {
            outcome: InferenceOutcome::Declined {},
        },
        state: StateUpdate::default(),
        claims: Vec::new(),
        notices: Vec::new(),
        dependencies: Vec::new(),
        extra_inputs: Vec::new(),
        evidence: EvidenceRecord {
            paths: vec![PathEvidenceRecord {
                path: "solo/package.json".into(),
                input_path: Some("@project/package.json".into()),
                authorizing_root: None,
                observation: ObservationRecord::File {
                    len: 2,
                    digest: blake3::hash(b"{}").to_hex().to_string(),
                },
            }],
        },
    };
    let body = record.encode().expect("encode the fixed record");
    let header = record.header(LOOKUP_HASH, &body);
    let cache = MemoryInferenceCache::default();
    runtime
        .block_on(cache.publish(PublishRequest {
            scope: &scope,
            lookup_hash: LOOKUP_HASH,
            header: &header,
            body: &body,
            evidence_paths: &[],
        }))
        .expect("publish the fixed record");

    let lookup = || {
        let attempted = Arc::new(AtomicU64::new(0));
        let candidates = runtime
            .block_on(cache.lookup(LookupRequest {
                scope: &scope,
                format: header.format,
                host_impl: &header.host_impl,
                lookup_hash: LOOKUP_HASH,
                max_candidates: 4,
                max_body_bytes: 1 << 20,
                max_total_bytes: 4 << 20,
                attempted_bytes: Arc::clone(&attempted),
            }))
            .expect("lookup");
        let valid = candidates.iter().all(|candidate| {
            let Ok(decoded) = InferenceRecord::decode(&candidate.body) else {
                return false;
            };
            decoded.evidence.paths.len() == 1
                && decoded
                    .validate_target(
                        CachedHook::InferProjects,
                        "@omni/javascript",
                        Some(&root),
                        "bench-identity",
                    )
                    .is_ok()
                && runtime
                    .block_on(inputs.validate_evidence(
                        "@omni/javascript",
                        CachedHook::InferProjects,
                        Some(&root),
                        &decoded.evidence,
                    ))
                    .expect("validation")
                    == EvidenceValidation::Unchanged
        });
        (candidates.len(), attempted.load(Ordering::Relaxed), valid)
    };

    let (hits, attempted, valid) = lookup();
    assert_eq!(hits, 1, "one warm candidate per lookup");
    assert_eq!(attempted, body.len() as u64, "the record's bytes, once");
    assert!(
        valid,
        "the warm record keeps its evidence and validates unchanged"
    );

    let mut best = Duration::MAX;
    for _ in 0..ROUNDS {
        let start = Instant::now();
        for _ in 0..LOOKUPS_PER_ROUND {
            std::hint::black_box(lookup());
        }
        best = best.min(start.elapsed() / LOOKUPS_PER_ROUND as u32);
    }
    println!(
        "plugin_inference warm lookup+validation: min {best:?} per hit (bound {BOUND:?}, {ROUNDS}x{LOOKUPS_PER_ROUND} lookups)"
    );
    assert!(
        best <= BOUND,
        "warm inference lookup {best:?} exceeds the {BOUND:?} bound"
    );

    criterion.bench_function("warm_lookup_validate", |bench| {
        bench.iter(|| std::hint::black_box(lookup()));
    });
}

criterion_group!(
    name = benches_group;
    config = Criterion::default();
    targets = plugin_inference
);
criterion_main!(benches_group);
