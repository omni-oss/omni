//! Old-artifact compatibility fixtures and Wasm export/overclaim gate (RFC 0024 §14.6).
#![cfg(feature = "plugin")]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use omni_plugin::{
    Budget, BudgetError, ClaimQueries, ClaimQueryRequest, ClaimQueryResponse,
    ErrorKind, ExistsRequest, InferProjectsHandler, InferProjectsRequest,
    InferenceContext, InferenceOutcome, LimitId, Limits, LocalTaskName,
    NeverCancelled, OwnedPluginServices, ProjectDiscoveryError,
    ReadObservation, ReadRequest, StateSnapshot, StateUpdate, TrackedInputs,
    WorkspacePath,
};
use omni_plugin_configurations::{PluginHook, PluginManifest};
use omni_plugin_runtime_wasm::discovery::{
    CompiledCache, CompiledPlugin, WasmProjectDiscovery,
};
use omni_plugin_runtime_wasm::engine::{
    RuntimeError, WasmEngine, WasmEngineConfig,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[derive(Deserialize)]
struct CompatMatrix {
    supported_contracts: Vec<SupportedContract>,
}

#[derive(Deserialize)]
struct SupportedContract {
    compat_dir: String,
    envelope: String,
    module_api: String,
    wit_package: String,
}

#[derive(Deserialize)]
struct DigestFile {
    contract_dir: String,
    artifacts: Vec<PinnedArtifact>,
}

#[derive(Deserialize)]
struct PinnedArtifact {
    file: String,
    sha256: String,
    envelope: String,
    module_api: String,
    wit_package: String,
}

#[derive(Deserialize)]
struct Transcript {
    envelope: String,
    module_api: String,
    cases: Vec<TranscriptCase>,
}

#[derive(Deserialize)]
struct TranscriptCase {
    name: String,
    root: String,
    expected_outcome: Option<String>,
    expected_project_name: Option<String>,
    expected_task_name: Option<String>,
    expected_claim_count: Option<usize>,
    expected_state_version: Option<u32>,
    expected_notice_code: Option<String>,
    expected_error: Option<String>,
}

struct StubInputs;

#[async_trait]
impl TrackedInputs for StubInputs {
    async fn read(
        &self,
        _request: ReadRequest,
    ) -> Result<ReadObservation, ProjectDiscoveryError> {
        Ok(ReadObservation::Found {
            path: WorkspacePath::parse("@project/package.json").expect("path"),
            bytes: b"{}".to_vec(),
        })
    }

    async fn exists(
        &self,
        _request: ExistsRequest,
    ) -> Result<bool, ProjectDiscoveryError> {
        Ok(false)
    }
}

struct NoClaims;

#[async_trait]
impl ClaimQueries for NoClaims {
    async fn claims(
        &self,
        _request: ClaimQueryRequest,
    ) -> Result<ClaimQueryResponse, ProjectDiscoveryError> {
        Ok(ClaimQueryResponse {
            results: Vec::new(),
        })
    }
}

struct NoBudget;

#[async_trait]
impl Budget for NoBudget {
    async fn remaining(&self, _limit: LimitId) -> Result<u64, BudgetError> {
        Ok(u64::MAX)
    }

    async fn check(
        &self,
        _limit: LimitId,
        _amount: u64,
    ) -> Result<u64, BudgetError> {
        Ok(u64::MAX)
    }
}

fn services(
    inputs: Arc<dyn TrackedInputs>,
    limits: &Limits,
) -> OwnedPluginServices {
    OwnedPluginServices {
        inputs: Some(inputs),
        limits: Some(Arc::new(limits.clone())),
        ..Default::default()
    }
}

fn verify_artifact_digest(
    bytes: &[u8],
    expected_sha256: &str,
) -> Result<(), String> {
    let actual = sha256_hex(bytes);
    if actual == expected_sha256 {
        Ok(())
    } else {
        Err(format!(
            "compat artifact digest mismatch: expected {expected_sha256}, got {actual}"
        ))
    }
}

fn test_limits() -> Limits {
    let mut limits = Limits::new();
    for (id, value) in [
        (LimitId::HookBatchDeadline, 5_000),
        (LimitId::MaxOutputBytes, 128 << 10),
        (LimitId::MaxReadBytes, 16 << 20),
        (LimitId::MaxStateBytes, 1 << 20),
        (LimitId::MaxNoticeBytes, 4096),
        (LimitId::MaxNoticesPerResponse, 64),
        (LimitId::MaxClaimsPerRoot, 1024),
        (LimitId::MaxClaimBytes, 2048),
        (LimitId::MaxClaimsTotal, 16384),
        (LimitId::MaxPathBytes, 1024),
        (LimitId::MaxTaskNameBytes, 256),
        (LimitId::MaxPackageNameBytes, 256),
        (LimitId::MaxPackageSystemBytes, 256),
        (LimitId::MaxVersionBytes, 128),
    ] {
        limits.set(id, value).expect("limit");
    }
    limits
}

#[tokio::test]
async fn every_supported_contract_compat_fixture_passes_transcript_and_digest()
{
    let root = repo_root();
    let matrix_path = root.join(
        "docs/rfc/0024-tiered-project-discovery-plugins/contract/compat-matrix.json",
    );
    let matrix: CompatMatrix = serde_json::from_str(
        &std::fs::read_to_string(&matrix_path)
            .expect("read compat-matrix.json"),
    )
    .expect("parse compat-matrix.json");

    assert!(
        !matrix.supported_contracts.is_empty(),
        "compat-matrix.json must list at least one supported contract"
    );

    let compat_root =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/compat");

    // Verify the set of directories under tests/compat/ equals the matrix's
    // compat_dir set so no orphaned fixture directory goes untested.
    let mut on_disk_dirs: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    for entry in std::fs::read_dir(&compat_root).expect("read tests/compat") {
        let entry = entry.expect("dir entry");
        if entry.path().is_dir() {
            on_disk_dirs
                .insert(entry.file_name().to_string_lossy().into_owned());
        }
    }
    let matrix_dirs: std::collections::BTreeSet<String> = matrix
        .supported_contracts
        .iter()
        .map(|c| c.compat_dir.clone())
        .collect();
    assert_eq!(
        on_disk_dirs, matrix_dirs,
        "tests/compat directories must exactly match compat-matrix.json"
    );

    for entry in &matrix.supported_contracts {
        let dir = compat_root.join(&entry.compat_dir);
        let digests: DigestFile = serde_json::from_str(
            &std::fs::read_to_string(dir.join("digests.json"))
                .expect("read digests.json"),
        )
        .expect("parse digests.json");
        assert_eq!(digests.contract_dir, entry.compat_dir);
        assert!(
            !digests.artifacts.is_empty(),
            "digests.json for `{}` must pin at least one artifact",
            entry.compat_dir
        );

        let manifest: PluginManifest = serde_json::from_str(
            &std::fs::read_to_string(dir.join("manifest.json"))
                .expect("read manifest.json"),
        )
        .expect("parse manifest.json");
        assert!(
            manifest.modules.project_discovery.is_some(),
            "compat manifest must declare project_discovery"
        );

        let transcript: Transcript = serde_json::from_str(
            &std::fs::read_to_string(dir.join("transcript.json"))
                .expect("read transcript.json"),
        )
        .expect("parse transcript.json");
        assert_eq!(transcript.envelope, entry.envelope);
        assert_eq!(transcript.module_api, entry.module_api);

        for pinned in &digests.artifacts {
            assert_eq!(pinned.envelope, entry.envelope);
            assert_eq!(pinned.module_api, entry.module_api);
            assert_eq!(pinned.wit_package, entry.wit_package);

            let bytes = std::fs::read(dir.join(&pinned.file))
                .expect("read pinned wasm artifact");
            verify_artifact_digest(&bytes, &pinned.sha256)
                .expect("pinned artifact digest must match");

            let config = WasmEngineConfig::default();
            let cache = Arc::new(CompiledCache::new(
                WasmEngine::new(config.clone()).expect("engine"),
                4,
                config.max_retained_component_bytes as usize,
            ));
            let discovery = Arc::new(WasmProjectDiscovery::new(
                Arc::clone(&cache),
                Arc::from(bytes.as_slice()),
            ));
            let limits = test_limits();
            let inputs = Arc::new(StubInputs) as Arc<dyn TrackedInputs>;
            let claims = NoClaims;
            let budget = NoBudget;
            let state = StateSnapshot::default();

            for case in &transcript.cases {
                let owned = services(Arc::clone(&inputs), &limits);
                let ctx = InferenceContext {
                    inputs: inputs.as_ref(),
                    claims: &claims,
                    state: &state,
                    limits: &limits,
                    cancellation: &NeverCancelled,
                    budget: &budget,
                    owned: Some(owned),
                };
                let request: InferProjectsRequest =
                    serde_json::from_value(serde_json::json!({
                        "envelope": {
                            "protocol": transcript.envelope,
                            "module": {
                                "name": "project_discovery",
                                "api": transcript.module_api,
                            },
                            "hook": "infer-projects",
                            "invocation_id": format!("compat-{}", case.name),
                            "options": {},
                            "negotiated_features": [],
                            "limits": {},
                        },
                        "roots": [{"root": case.root}],
                    }))
                    .expect("build request");

                let result = discovery.infer_projects(&ctx, request).await;

                if let Some(expected_error) = &case.expected_error {
                    let error = result.expect_err(&case.name);
                    assert_eq!(
                        expected_error, "plugin_crash",
                        "unexpected expected_error `{expected_error}`"
                    );
                    assert_eq!(
                        error.kind,
                        ErrorKind::Internal,
                        "case `{}`: got {error:?}",
                        case.name
                    );
                    continue;
                }

                let response = result.expect(&case.name);
                assert_eq!(response.results.len(), 1, "case `{}`", case.name);
                let item = &response.results[0];

                if let Some(expected_outcome) = &case.expected_outcome {
                    match expected_outcome.as_str() {
                        "accepted" => match &item.outcome {
                            InferenceOutcome::Accepted { project } => {
                                if let Some(name) = &case.expected_project_name
                                {
                                    let actual = match &project.name {
                                        config_utils::presence::Presence::Value(
                                            Some(value),
                                        ) => Some(value.as_str()),
                                        _ => None,
                                    };
                                    assert_eq!(
                                        actual,
                                        Some(name.as_str()),
                                        "case `{}`",
                                        case.name
                                    );
                                }
                                if let Some(task) = &case.expected_task_name {
                                    let task_key = LocalTaskName::parse(task)
                                        .expect("task");
                                    let has_task = match &project.tasks {
                                        config_utils::presence::Presence::Value(
                                            Some(map),
                                        ) => map.contains_key(&task_key),
                                        _ => false,
                                    };
                                    assert!(
                                        has_task,
                                        "case `{}` missing task `{task}`",
                                        case.name
                                    );
                                }
                            }
                            other => panic!(
                                "case `{}` expected accepted, got {other:?}",
                                case.name
                            ),
                        },
                        "declined" => assert!(
                            matches!(
                                item.outcome,
                                InferenceOutcome::Declined {}
                            ),
                            "case `{}` expected declined, got {:?}",
                            case.name,
                            item.outcome
                        ),
                        other => panic!("unknown expected_outcome `{other}`"),
                    }
                }

                if let Some(claim_count) = case.expected_claim_count {
                    assert_eq!(
                        item.claims.len(),
                        claim_count,
                        "case `{}`",
                        case.name
                    );
                }
                if let Some(version) = case.expected_state_version {
                    match &item.state {
                        StateUpdate::Replace(val) => {
                            assert_eq!(
                                val.version, version,
                                "case `{}`",
                                case.name
                            );
                        }
                        other => panic!(
                            "case `{}` expected state replace v{version}, got {other:?}",
                            case.name
                        ),
                    }
                }
                if let Some(code) = &case.expected_notice_code {
                    assert!(
                        item.notices.iter().any(|n| n.code == *code),
                        "case `{}` missing notice `{code}`",
                        case.name
                    );
                }
            }

            // Also confirm on-workspace succeeds against the pinned artifact.
            let compiled = cache.get_or_compile(&bytes).expect("compiled");
            let ws_owned = services(Arc::clone(&inputs), &limits);
            let ws_out = compiled
                .invoke(
                    PluginHook::OnWorkspace,
                    "{}".into(),
                    ws_owned,
                    Duration::from_secs(2),
                )
                .await
                .expect("on-workspace");
            assert_eq!(ws_out, "{}");
        }
    }
}

#[test]
fn tampered_compat_artifact_is_rejected_by_digest_guard() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/compat/0.1");
    let digests: DigestFile = serde_json::from_str(
        &std::fs::read_to_string(dir.join("digests.json"))
            .expect("read digests.json"),
    )
    .expect("parse digests.json");
    let pinned = &digests.artifacts[0];
    let mut bytes =
        std::fs::read(dir.join(&pinned.file)).expect("read pinned wasm");
    bytes[0] ^= 0xff;
    let error = verify_artifact_digest(&bytes, &pinned.sha256)
        .expect_err("tampered bytes must fail digest verification");
    assert!(error.contains("digest mismatch"), "{error}");
}

#[test]
fn wasm_component_with_unauthorized_or_missing_exports_fails_load_validation() {
    let engine = WasmEngine::new(WasmEngineConfig::default()).expect("engine");
    let conformance_bytes = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/conformance-guest/conformance.wasm"),
    )
    .expect("read conformance guest");
    let error = CompiledPlugin::new(&engine, &conformance_bytes)
        .expect_err("conformance world must fail production export validation");
    assert!(
        matches!(error, RuntimeError::InvalidImport(_)),
        "expected InvalidImport on missing/unauthorized export, got: {error:?}"
    );
}
