#![cfg(feature = "plugin")]

//! The Wasm tier of the RFC 0024 conformance driver. The driver, the case
//! table and the validators live in `omni_plugin::test_support`; this file only
//! moves candidates across the Wasm boundary.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use omni_plugin::test_support::{
    CASE_KINDS, ConformanceTier, RuntimeIdentity, TierReport, compare_reports,
    expected_guest_policy, run_tier,
};
use omni_plugin::{
    ExistsRequest, LimitId, Limits, OwnedPluginServices, ProjectDiscoveryError,
    ReadObservation, ReadRequest, TrackedInputs,
};
use omni_plugin_configurations::PluginHook;
use omni_plugin_runtime_wasm::discovery::{CacheKey, CompiledCache};
use omni_plugin_runtime_wasm::engine::{
    RuntimeError, WasmEngine, WasmEngineConfig,
};
use serde_json::Value;

wasmtime::component::bindgen!({
    path: "tests/fixtures/conformance-wit",
    world: "conformance",
});

fn read(path: &str) -> Vec<u8> {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(path);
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

fn services() -> OwnedPluginServices {
    let mut limits = Limits::new();
    limits
        .set(LimitId::HookBatchDeadline, 500)
        .expect("deadline");
    limits
        .set(LimitId::MaxOutputBytes, 1 << 20)
        .expect("output cap");
    limits
        .set(LimitId::MaxReadBytes, 1 << 20)
        .expect("read cap");
    OwnedPluginServices {
        inputs: Some(Arc::new(Inputs)),
        limits: Some(Arc::new(limits)),
        ..Default::default()
    }
}

struct WasmTier {
    runtime: tokio::runtime::Runtime,
    plugin: Arc<omni_plugin_runtime_wasm::discovery::CompiledPlugin>,
    store: wasmtime::Store<()>,
    bindings: Conformance,
    identity: RuntimeIdentity,
}

impl WasmTier {
    fn new() -> Self {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let cache = cache();
        let production = read("fixtures/rust-guest/plugin.wasm");
        let plugin = cache.get_or_compile(&production).expect("compile");
        let key = CacheKey::for_bytes(cache.engine(), &production);

        let engine =
            WasmEngine::new(WasmEngineConfig::default()).expect("engine");
        let conformance_bytes =
            read("tests/fixtures/conformance-guest/conformance.wasm");
        let conformance_key = CacheKey::for_bytes(&engine, &conformance_bytes);
        let component = engine
            .compile(&conformance_bytes)
            .expect("conformance component");
        let linker = wasmtime::component::Linker::<()>::new(engine.engine());
        let mut store = wasmtime::Store::new(engine.engine(), ());
        store.set_fuel(u64::MAX / 2).expect("fuel");
        store.set_epoch_deadline(1_000_000);
        let instance = runtime
            .block_on(linker.instantiate_async(&mut store, &component))
            .expect("instantiate conformance guest");
        let bindings =
            Conformance::new(&mut store, &instance).expect("bindings");
        Self {
            runtime,
            plugin,
            store,
            bindings,
            identity: RuntimeIdentity {
                component_digest: Some(key.digest.clone()),
                engine_fingerprint: Some(key.engine_fingerprint),
                build_identity: Some(format!(
                    "production-policy-guest(rust-guest/plugin.wasm)={};payload-transport-guest(conformance.wasm)={}",
                    key.digest, conformance_key.digest
                )),
            },
        }
    }

    fn run_case(&mut self, case: &str) -> Result<String, String> {
        self.bindings
            .omni_conformance_case_runner()
            .call_run_case(&mut self.store, case)
            .map_err(|error| error.to_string())
    }
}

impl ConformanceTier for WasmTier {
    fn name(&self) -> &str {
        "wasm"
    }

    fn identity(&self) -> RuntimeIdentity {
        self.identity.clone()
    }

    fn transport(
        &mut self,
        _id: &str,
        _case_index: usize,
        candidate: &str,
    ) -> Result<String, String> {
        self.run_case(&format!("echo:{candidate}"))
    }

    fn guest_policy(
        &mut self,
        root: &str,
        declined: bool,
    ) -> Result<Value, String> {
        let request = if declined {
            format!(r#"{{"root":"{root}","DECLINE":true}}"#)
        } else {
            format!(r#"{{"root":"{root}"}}"#)
        };
        let output = self
            .runtime
            .block_on(self.plugin.invoke(
                PluginHook::InferProjects,
                request,
                services(),
                Duration::from_millis(500),
            ))
            .map_err(|error| error.to_string())?;
        serde_json::from_str(&output).map_err(|error| error.to_string())
    }
}

fn native_report() -> TierReport {
    struct Native;
    impl ConformanceTier for Native {
        fn name(&self) -> &str {
            "native"
        }
        fn identity(&self) -> RuntimeIdentity {
            RuntimeIdentity {
                build_identity: Some("omni_plugin test_support".into()),
                ..Default::default()
            }
        }
        fn transport(
            &mut self,
            _id: &str,
            _case_index: usize,
            candidate: &str,
        ) -> Result<String, String> {
            Ok(candidate.to_owned())
        }
        fn guest_policy(
            &mut self,
            root: &str,
            declined: bool,
        ) -> Result<Value, String> {
            Ok(expected_guest_policy(root, declined))
        }
    }
    run_tier(&mut Native).expect("native tier")
}

#[test]
fn wasm_tier_matches_native_for_every_h_case() {
    let native = native_report();
    let wasm = run_tier(&mut WasmTier::new()).expect("wasm tier");
    compare_reports(&native, &wasm).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(wasm.cases.len(), CASE_KINDS.len() + 2);

    // Runtime and artifact identity is reported, not compared.
    assert!(native.identity.component_digest.is_none());
    assert!(wasm.identity.component_digest.is_some());
    assert!(wasm.identity.engine_fingerprint.is_some());
    let build_identity = wasm
        .identity
        .build_identity
        .as_deref()
        .expect("labeled artifact digests");
    assert!(
        build_identity.contains("rust-guest/plugin.wasm")
            && build_identity.contains("conformance.wasm"),
        "expected both guest artifacts in build_identity: {build_identity}"
    );
    assert_ne!(native.identity, wasm.identity);
}

#[test]
fn a_tier_difference_is_reported_not_erased() {
    let native = native_report();
    let mut tampered = native.clone();
    tampered.tier = "wasm".into();
    for outcomes in tampered.cases.values_mut() {
        for outcome in outcomes {
            outcome.provenance.tier = "wasm".into();
        }
    }
    compare_reports(&native, &tampered)
        .expect("tier tag alone is not compared");
    let first = tampered.cases.get_mut("H03").expect("H03");
    first[0].error_kind = Some("different".into());
    assert!(compare_reports(&native, &tampered).is_err());
}

#[test]
fn conformance_guest_named_cases_are_still_served() {
    let mut tier = WasmTier::new();
    for (case, kind) in [
        ("H03-declined-project", "infer"),
        ("H03-sibling-project", "infer"),
        ("H03-double-tag", "infer"),
        ("H08-command-alias", "task"),
        ("H23-base-command", "task"),
    ] {
        let raw = tier.run_case(case).expect("run-case");
        let value: Value = serde_json::from_str(&raw).expect("raw JSON");
        match kind {
            "infer" => assert!(
                serde_json::from_value::<omni_plugin::InferProjectsResult>(
                    value
                )
                .is_err(),
                "{case}: expected a rejected inference result"
            ),
            _ => assert!(
                serde_json::from_value::<omni_plugin::TaskContribution>(value)
                    .is_err(),
                "{case}: expected a rejected task contribution"
            ),
        }
    }
}

#[test]
fn production_loader_rejects_the_conformance_world_by_export_name() {
    let cache = cache();
    let error = cache
        .get_or_compile(&read(
            "tests/fixtures/conformance-guest/conformance.wasm",
        ))
        .expect_err("the production loader must reject the conformance world");
    match error {
        RuntimeError::InvalidImport(message) => {
            assert!(
                message.contains("unauthorized component export")
                    && message.contains("omni:conformance/case-runner@0.1.0"),
                "unexpected unauthorized-export diagnostic: {message}"
            );
        }
        other => panic!("expected RuntimeError::InvalidImport, got {other:?}"),
    }
}
