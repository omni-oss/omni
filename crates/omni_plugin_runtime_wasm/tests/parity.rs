#![cfg(feature = "plugin")]

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use omni_plugin::{
    Budget, BudgetError, ClaimQueries, ClaimQueryRequest, ClaimQueryResponse,
    ErrorKind, ExistsRequest, InferProjectsHandler, InferProjectsRequest,
    InferProjectsResponse, InferenceContext, LimitId, Limits, NeverCancelled,
    OwnedPluginServices, ProjectDiscoveryError, ReadObservation, ReadRequest,
    StateSnapshot, TrackedInputs,
};
use omni_plugin_configurations::PluginHook;
use omni_plugin_runtime_wasm::discovery::{
    CompiledCache, WasmProjectDiscovery,
};
use omni_plugin_runtime_wasm::engine::{WasmEngine, WasmEngineConfig};

wasmtime::component::bindgen!({
    path: "tests/fixtures/conformance-wit",
    world: "conformance",
});

fn fixture() -> Vec<u8> {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/rust-guest/plugin.wasm");
    std::fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "missing fixture {}: {error}; run scripts/build-plugin-fixtures.sh",
            path.display()
        )
    })
}

fn cache() -> CompiledCache {
    let config = WasmEngineConfig::default();
    CompiledCache::new(
        WasmEngine::new(config.clone()).expect("engine"),
        4,
        config.max_retained_component_bytes as usize,
    )
}

struct Inputs;

#[async_trait]
impl TrackedInputs for Inputs {
    async fn read(
        &self,
        _request: ReadRequest,
    ) -> Result<ReadObservation, ProjectDiscoveryError> {
        Ok(ReadObservation::Found {
            path: omni_plugin::WorkspacePath::parse("@project/package.json")
                .expect("path"),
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

struct SlowInputs;

#[async_trait]
impl TrackedInputs for SlowInputs {
    async fn read(
        &self,
        _request: ReadRequest,
    ) -> Result<ReadObservation, ProjectDiscoveryError> {
        // The guest calls read first; this future must be dropped when the
        // attempt deadline fires.
        tokio::time::sleep(Duration::from_secs(30)).await;
        Ok(ReadObservation::Missing {
            path: omni_plugin::WorkspacePath::parse("@project/package.json")
                .expect("path"),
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

fn limits(batch_ms: u64, output_bytes: u64) -> Limits {
    let mut limits = Limits::new();
    limits
        .set(LimitId::HookBatchDeadline, batch_ms)
        .expect("batch deadline");
    limits
        .set(LimitId::MaxOutputBytes, output_bytes)
        .expect("output cap");
    limits
        .set(LimitId::MaxReadBytes, 1 << 20)
        .expect("read cap");
    limits
}

/// The native counterpart of the committed fixture's discovery policy. The two
/// tiers meet at the same normalized JSON socket: the guest returns JSON and
/// this returns the typed response serialized to JSON.
fn native_fixture(root: &str, declined: bool) -> InferProjectsResponse {
    let value = if declined {
        serde_json::json!({
            "results": [{
                "root": root,
                "outcome": {"declined": {}},
            }]
        })
    } else {
        serde_json::json!({
            "results": [{
                "root": root,
                "outcome": {
                    "accepted": {
                        "project": {
                            "name": "fixture",
                            "tasks": {
                                "build": {
                                    "exec": {
                                        "kind": "argv",
                                        "argv": [
                                            {"literal": "echo"},
                                            {"literal": "build"}
                                        ]
                                    }
                                }
                            }
                        }
                    }
                }
            }]
        })
    };
    serde_json::from_value(value).expect("native fixture response")
}

fn normalized(response: &InferProjectsResponse) -> serde_json::Value {
    serde_json::to_value(response).expect("serialize response")
}

fn request(root: &str, declined: bool) -> String {
    if declined {
        format!(r#"{{"root":"{root}","DECLINE":true}}"#)
    } else {
        format!(r#"{{"root":"{root}"}}"#)
    }
}

#[tokio::test]
async fn native_and_wasm_match_for_guest_h_cases() {
    let cache = cache();
    let plugin = cache.get_or_compile(&fixture()).expect("compile");
    let services = services(Arc::new(Inputs), &limits(500, 1 << 20));

    for root in [".", "packages/app"] {
        for declined in [false, true] {
            let output = plugin
                .invoke(
                    PluginHook::InferProjects,
                    request(root, declined),
                    services.clone(),
                    Duration::from_millis(500),
                )
                .await
                .expect("invoke");
            let wasm: InferProjectsResponse =
                serde_json::from_str(&output).expect("typed wasm output");
            assert_eq!(
                normalized(&wasm),
                normalized(&native_fixture(root, declined)),
                "native and Wasm disagree for root {root}, declined {declined}"
            );
        }
    }
}

#[tokio::test]
async fn fresh_and_reused_instances_and_retry_match() {
    let cache = cache();
    let plugin = cache.get_or_compile(&fixture()).expect("compile");
    let services = services(Arc::new(Inputs), &limits(500, 1 << 20));

    let first = plugin
        .invoke(
            PluginHook::InferProjects,
            request(".", false),
            services.clone(),
            Duration::from_millis(500),
        )
        .await
        .expect("first");
    let reused = plugin
        .invoke(
            PluginHook::InferProjects,
            request(".", false),
            services.clone(),
            Duration::from_millis(500),
        )
        .await
        .expect("reused");
    assert_eq!(first, reused);

    let error = plugin
        .invoke(
            PluginHook::InferProjects,
            r#"{"root":".","TRAP":true}"#.into(),
            services.clone(),
            Duration::from_millis(500),
        )
        .await
        .expect_err("trap");
    assert!(format!("{error}").contains("trap"), "{error}");

    let retried = plugin
        .invoke(
            PluginHook::InferProjects,
            request(".", false),
            services,
            Duration::from_millis(500),
        )
        .await
        .expect("engine is usable after a trap");
    assert_eq!(first, retried);
    assert_eq!(cache.len(), 1);
}

#[tokio::test]
async fn output_cap_rejects_oversized_output_before_decode() {
    let cache = cache();
    // The fixture's accepted-project output is larger than one byte, so a
    // one-byte transport cap proves the adapter checks the encoded response
    // before the host decodes or commits it.
    let limits = limits(2_000, 1);
    let discovery = Arc::new(WasmProjectDiscovery::new(
        Arc::new(cache),
        Arc::from(fixture()),
    ));
    let inputs = Arc::new(Inputs) as Arc<dyn TrackedInputs>;
    let owned = services(Arc::clone(&inputs), &limits);
    let state = StateSnapshot::default();
    let claim_queries = NoClaims;
    let budget = NoBudget;
    let ctx = InferenceContext {
        inputs: inputs.as_ref(),
        claims: &claim_queries,
        state: &state,
        limits: &limits,
        cancellation: &NeverCancelled,
        budget: &budget,
        owned: Some(owned),
    };
    let request: InferProjectsRequest =
        serde_json::from_value(serde_json::json!({
            "envelope": {
                "protocol": "0.1.0",
                "module": {"name": "project_discovery", "api": "0.1.0"},
                "hook": "infer-projects",
                "invocation_id": "cap",
                "options": {},
                "negotiated_features": [],
                "limits": {}
            },
            "roots": [{"root": "."}]
        }))
        .expect("request");

    let started = Instant::now();
    let error = discovery
        .infer_projects(&ctx, request)
        .await
        .expect_err("output must be capped");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(error.kind, ErrorKind::LimitExceeded, "{error}");
    let detail = error.detail.expect("limit detail");
    assert_eq!(detail.limit, Some(LimitId::MaxOutputBytes));
    assert_eq!(detail.configured, Some(1));
    assert!(detail.observed.expect("observed") > 1);
}

#[tokio::test]
async fn slow_host_read_is_dropped_near_the_deadline() {
    let cache = cache();
    let limits = limits(50, 1 << 20);
    let discovery = Arc::new(WasmProjectDiscovery::new(
        Arc::new(cache),
        Arc::from(fixture()),
    ));
    let inputs = Arc::new(SlowInputs) as Arc<dyn TrackedInputs>;
    let owned = services(Arc::clone(&inputs), &limits);
    let state = StateSnapshot::default();
    let claim_queries = NoClaims;
    let budget = NoBudget;
    let ctx = InferenceContext {
        inputs: inputs.as_ref(),
        claims: &claim_queries,
        state: &state,
        limits: &limits,
        cancellation: &NeverCancelled,
        budget: &budget,
        owned: Some(owned),
    };
    let request: InferProjectsRequest =
        serde_json::from_value(serde_json::json!({
            "envelope": {
                "protocol": "0.1.0",
                "module": {"name": "project_discovery", "api": "0.1.0"},
                "hook": "infer-projects",
                "invocation_id": "slow",
                "options": {},
                "negotiated_features": [],
                "limits": {}
            },
            "roots": [{"root": "."}]
        }))
        .expect("request");

    let started = Instant::now();
    let error = discovery
        .infer_projects(&ctx, request)
        .await
        .expect_err("slow read must be cancelled");
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(2), "elapsed {elapsed:?}");
    assert_eq!(error.kind, ErrorKind::Timeout, "{error}");
}

fn h_fixture(id: &str) -> serde_json::Value {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/rfc/0024-tiered-project-discovery-plugins/contract/fixtures/h")
        .join(format!("{id}.json"));
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    serde_json::from_str(&text).expect("fixture JSON")
}

#[test]
fn host_boundary_classification_matches_for_all_h_cases() {
    use omni_plugin::test_support::{HClassification, classify_h};

    for number in 1..=25 {
        let id = format!("H{number:02}");
        let fixture = h_fixture(&id);
        let classification =
            classify_h(&id, &fixture).unwrap_or_else(|error| panic!("{error}"));
        let executable = fixture["executable"].as_bool().unwrap_or(false);
        if !executable {
            assert_eq!(
                classification,
                HClassification::Documented,
                "{id} must be documented-only"
            );
            continue;
        }
        assert_ne!(
            classification,
            HClassification::Documented,
            "{id} is executable"
        );
        if !matches!(id.as_str(), "H01" | "H02" | "H03") {
            continue;
        }
        if let Some(expected) = fixture["expected"]["cases"]
            .as_array()
            .and_then(|cases| cases.first())
            .and_then(|case| case["classification"].as_str())
        {
            match expected {
                "valid" => {
                    assert_eq!(classification, HClassification::Valid, "{id}")
                }
                "invalid" => {
                    assert_eq!(classification, HClassification::Invalid, "{id}")
                }
                _ => {}
            }
        }
    }
}

#[test]
fn h15_h16_h17_remain_documented_only() {
    use omni_plugin::test_support::{HClassification, classify_h};
    for id in ["H15", "H16", "H17"] {
        let fixture = h_fixture(id);
        assert_eq!(
            fixture["executable"].as_bool(),
            Some(false),
            "{id} must stay documented-only"
        );
        assert_eq!(
            classify_h(id, &fixture).expect("classify"),
            HClassification::Documented
        );
    }
}

#[tokio::test]
async fn guest_switches_exercise_empty_claims_read_and_exists() {
    let cache = cache();
    let plugin = cache.get_or_compile(&fixture()).expect("compile");
    let services = services(Arc::new(Inputs), &limits(500, 1 << 20));

    let empty = plugin
        .invoke(
            PluginHook::InferProjects,
            r#"{"root":".","EMPTY":true}"#.into(),
            services.clone(),
            Duration::from_millis(500),
        )
        .await
        .expect("empty accepted project");
    let empty: InferProjectsResponse =
        serde_json::from_str(&empty).expect("empty response");
    assert!(matches!(
        empty.results[0].outcome,
        omni_plugin::InferenceOutcome::Accepted { .. }
    ));

    let claims = plugin
        .invoke(
            PluginHook::InferProjects,
            r#"{"root":".","CLAIMS":true}"#.into(),
            services.clone(),
            Duration::from_millis(500),
        )
        .await
        .expect("decline with supporting data");
    let claims: InferProjectsResponse =
        serde_json::from_str(&claims).expect("claims response");
    assert!(!claims.results[0].claims.is_empty());
    assert!(!claims.results[0].notices.is_empty());

    for switch in ["EXISTS", "READ_RESULT"] {
        let request = format!(r#"{{"root":".","{switch}":true}}"#);
        plugin
            .invoke(
                PluginHook::InferProjects,
                request,
                services.clone(),
                Duration::from_millis(500),
            )
            .await
            .unwrap_or_else(|error| panic!("{switch}: {error}"));
    }
}

#[tokio::test]
async fn conformance_guest_drives_raw_wire_cases() {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/conformance-guest/conformance.wasm");
    let bytes = std::fs::read(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let engine = WasmEngine::new(WasmEngineConfig::default()).expect("engine");
    let component = engine.compile(&bytes).expect("conformance component");
    let linker = wasmtime::component::Linker::<()>::new(engine.engine());
    let mut store = wasmtime::Store::new(engine.engine(), ());
    store.set_fuel(10_000_000).expect("fuel");
    store.set_epoch_deadline(1_000_000);
    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate conformance guest");
    let bindings = Conformance::new(&mut store, &instance).expect("bindings");
    for (case, id, kind) in [
        ("H03-declined-project", "H03", "infer"),
        ("H03-sibling-project", "H03", "infer"),
        ("H03-double-tag", "H03", "infer"),
        ("H08-command-alias", "H08", "task"),
        ("H23-base-command", "H23", "task"),
    ] {
        let raw = bindings
            .omni_conformance_case_runner()
            .call_run_case(&mut store, case)
            .expect("run-case");
        let value: serde_json::Value =
            serde_json::from_str(&raw).expect("raw JSON candidate");
        match kind {
            "infer" => assert!(
                serde_json::from_value::<omni_plugin::InferProjectsResult>(
                    value
                )
                .is_err(),
                "{id}/{case}: expected a rejected inference result"
            ),
            "task" => assert!(
                serde_json::from_value::<omni_plugin::TaskContribution>(value)
                    .is_err(),
                "{id}/{case}: expected a rejected task contribution"
            ),
            _ => unreachable!(),
        }
    }
}

#[test]
fn fixture_manifest_has_its_own_workspace_and_lockfile() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/rust-guest");
    let manifest =
        std::fs::read_to_string(dir.join("Cargo.toml")).expect("manifest");
    assert!(manifest.contains("[workspace]"));
    assert!(dir.join("Cargo.lock").exists());
    let source = std::fs::read_to_string(dir.join("src/lib.rs"))
        .expect("fixture source");
    assert!(source.contains("../../wit/project-discovery"));
    assert!(
        dir.parent()
            .expect("crate dir")
            .parent()
            .expect("manifest dir")
            .join("wit/project-discovery")
            .exists()
    );
}
