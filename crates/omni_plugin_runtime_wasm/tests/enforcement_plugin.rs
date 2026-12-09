#![cfg(feature = "plugin")]

//! P13.2/P13.4 enforcement: a bad guest fails within budget and the engine
//! stays usable. These cases need the production guest and host adapter, so the
//! target requires the `plugin` feature.

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use omni_plugin::{
    Budget, BudgetError, ExistsRequest, LimitId, Limits, OwnedPluginServices,
    ProjectDiscoveryError, ReadObservation, ReadRequest, TrackedInputs,
};
use omni_plugin_configurations::PluginHook;
use omni_plugin_runtime_wasm::discovery::CompiledPlugin;
use omni_plugin_runtime_wasm::engine::{WasmEngine, WasmEngineConfig};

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

fn plugin() -> CompiledPlugin {
    CompiledPlugin::new(
        &WasmEngine::new(WasmEngineConfig::default()).expect("engine"),
        &fixture(),
    )
    .expect("compile")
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
        Ok(true)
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

fn services(limits: &Limits) -> OwnedPluginServices {
    let _ = NoBudget;
    OwnedPluginServices {
        inputs: Some(Arc::new(Inputs)),
        limits: Some(Arc::new(limits.clone())),
        ..Default::default()
    }
}

fn limits() -> Limits {
    let mut limits = Limits::new();
    limits.set(LimitId::HookBatchDeadline, 5_000).unwrap();
    limits.set(LimitId::MaxOutputBytes, 1 << 20).unwrap();
    limits.set(LimitId::MaxReadBytes, 1 << 20).unwrap();
    limits
        .set(LimitId::MaxRuntimeMemoryBytes, 16 << 20)
        .unwrap();
    limits
}

async fn invoke(
    plugin: &CompiledPlugin,
    request: &str,
    limits: &Limits,
    deadline: Duration,
) -> Result<String, String> {
    plugin
        .invoke(
            PluginHook::InferProjects,
            request.to_owned(),
            services(limits),
            deadline,
        )
        .await
        .map_err(|error| error.to_string())
}

async fn assert_usable(plugin: &CompiledPlugin, limits: &Limits) {
    let value =
        invoke(plugin, r#"{"root":"."}"#, limits, Duration::from_secs(2))
            .await
            .expect("engine is usable after the failure");
    assert!(value.contains("fixture"), "{value}");
}

#[tokio::test]
async fn infinite_loop_stops_within_deadline() {
    let plugin = plugin();
    let limits = limits();
    let started = Instant::now();
    let error = invoke(
        &plugin,
        r#"{"root":".","SPIN":true}"#,
        &limits,
        Duration::from_millis(200),
    )
    .await
    .expect_err("spin must stop");
    assert!(started.elapsed() < Duration::from_secs(3), "{error}");
    assert_usable(&plugin, &limits).await;
}

#[tokio::test]
async fn memory_growth_is_a_typed_limit() {
    let plugin = plugin();
    let limits = limits();
    let error = invoke(
        &plugin,
        r#"{"root":".","GROW":true}"#,
        &limits,
        Duration::from_secs(2),
    )
    .await
    .expect_err("growth must fail");
    assert!(
        error.to_lowercase().contains("memory")
            || error.to_lowercase().contains("limit")
            || error.to_lowercase().contains("fuel"),
        "{error}"
    );
    assert_usable(&plugin, &limits).await;
}

#[tokio::test]
async fn read_flood_stops_at_budget() {
    let plugin = plugin();
    let mut limits = limits();
    limits.set(LimitId::MaxReadBytes, 8).unwrap();
    let started = Instant::now();
    let error = invoke(
        &plugin,
        r#"{"root":".","READ_FLOOD":true}"#,
        &limits,
        Duration::from_millis(200),
    )
    .await
    .expect_err("read flood must stop");
    assert!(started.elapsed() < Duration::from_secs(3), "{error}");
    assert!(
        error.to_lowercase().contains("limit")
            || error.to_lowercase().contains("read"),
        "{error}"
    );
    assert_usable(&plugin, &limits).await;
}

#[tokio::test]
async fn engine_is_usable_after_each_failure() {
    let plugin = plugin();
    let limits = limits();
    let _ = invoke(
        &plugin,
        r#"{"root":".","TRAP":true}"#,
        &limits,
        Duration::from_secs(2),
    )
    .await
    .expect_err("trap");
    assert_usable(&plugin, &limits).await;
}
