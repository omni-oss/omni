//! Warm inference-cache hit path (RFC 0024 P08.1 guard).
//!
//! One fixed record is published to the in-memory cache and looked up, then its
//! captured file evidence is re-validated against the live input view (the
//! warm hit path: lookup plus validation). Deterministic counters pin the work
//! per hit (one candidate, the record's bytes attempted, one validation). The
//! min-of-N latency per hit is asserted against a 1 ms bound; the process exits
//! non-zero when it is exceeded.
#![allow(clippy::disallowed_macros)]

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use omni_cache::inference::{
    CacheHeader, CacheScope, InferenceCache, LookupRequest,
    MemoryInferenceCache, PublishRequest,
};
use omni_context::input_view_service::InputViewEvidence;
use omni_plugin::ProjectRootId;
use omni_plugin_host::{
    CachedHook, EvidenceRecord, EvidenceValidation, InferenceInputs,
    ObservationRecord, PathEvidenceRecord,
};

const BOUND: Duration = Duration::from_millis(1);
const ROUNDS: usize = 30;
const LOOKUPS_PER_ROUND: usize = 200;
const BODY_BYTES: usize = 4096;

fn main() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("tokio runtime");
    let scope = CacheScope::from_canonical_root(Path::new(
        "/omni-bench/plugin-inference",
    ));
    let cache = MemoryInferenceCache::default();
    let body = vec![b'x'; BODY_BYTES];
    let header = CacheHeader {
        format: 1,
        host_impl: "bench".into(),
        hook: "infer-projects".into(),
        lookup_hash: "bench-lookup".into(),
        identity_hash: "bench-identity".into(),
        body_len: BODY_BYTES as u64,
        body_hash: blake3::hash(&body).to_hex().to_string(),
    };
    runtime
        .block_on(cache.publish(PublishRequest {
            scope: &scope,
            lookup_hash: "bench-lookup",
            header: &header,
            body: &body,
            evidence_paths: &[],
        }))
        .expect("publish the fixed record");

    let tmp = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(tmp.path().join("solo")).expect("solo");
    std::fs::write(tmp.path().join("solo/package.json"), b"{}")
        .expect("marker");
    let inputs = InputViewEvidence::open(tmp.path()).expect("input view");
    let root = ProjectRootId::new(
        omni_plugin::WorkspacePath::parse("solo").expect("root"),
    );
    let evidence = EvidenceRecord {
        paths: vec![PathEvidenceRecord {
            path: "solo/package.json".into(),
            input_path: Some("@project/package.json".into()),
            authorizing_root: None,
            observation: ObservationRecord::File {
                len: 2,
                digest: blake3::hash(b"{}").to_hex().to_string(),
            },
        }],
    };
    let validate = || {
        runtime
            .block_on(inputs.validate_evidence(
                "@omni/javascript",
                CachedHook::InferProjects,
                Some(&root),
                &evidence,
            ))
            .expect("validation")
    };
    assert_eq!(validate(), EvidenceValidation::Unchanged, "fresh evidence");

    let lookup = || {
        let attempted = Arc::new(AtomicU64::new(0));
        let candidates = runtime
            .block_on(cache.lookup(LookupRequest {
                scope: &scope,
                format: 1,
                host_impl: "bench",
                lookup_hash: "bench-lookup",
                max_candidates: 4,
                max_body_bytes: 1 << 20,
                max_total_bytes: 4 << 20,
                attempted_bytes: Arc::clone(&attempted),
            }))
            .expect("lookup");
        let valid = validate() == EvidenceValidation::Unchanged;
        (candidates.len(), attempted.load(Ordering::Relaxed), valid)
    };

    let (hits, attempted, valid) = lookup();
    assert_eq!(hits, 1, "one warm candidate per lookup");
    assert_eq!(attempted, BODY_BYTES as u64, "the record's bytes, once");
    assert!(valid, "the warm record validates unchanged");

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
    if best > BOUND {
        eprintln!("warm inference lookup {best:?} exceeds the {BOUND:?} bound");
        std::process::exit(1);
    }
}
