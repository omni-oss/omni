#![cfg(feature = "plugin")]

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use omni_plugin::{
    ExistsRequest, OwnedPluginServices, ProjectDiscoveryError, ReadObservation,
    ReadRequest, TrackedInputs,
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

struct Inputs;

#[async_trait]
impl TrackedInputs for Inputs {
    async fn read(
        &self,
        request: ReadRequest,
    ) -> Result<ReadObservation, ProjectDiscoveryError> {
        let _ = request;
        Ok(ReadObservation::Found {
            path: omni_plugin::WorkspacePath::parse("package.json")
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
    OwnedPluginServices {
        inputs: Some(Arc::new(Inputs)),
        ..Default::default()
    }
}

#[tokio::test]
async fn adapter_runs_the_fixture_in_a_fresh_store() {
    let engine = WasmEngine::new(WasmEngineConfig::default()).expect("engine");
    let plugin = CompiledPlugin::new(&engine, &fixture()).expect("compile");
    let output = plugin
        .invoke(
            PluginHook::InferProjects,
            r#"{"root":"."}"#.into(),
            services(),
            Duration::from_millis(500),
        )
        .await
        .expect("invoke");
    assert!(output.contains("fixture"), "{output}");
}

#[tokio::test]
async fn adapter_cancels_a_spinning_guest_near_the_deadline() {
    let engine = WasmEngine::new(WasmEngineConfig::default()).expect("engine");
    let plugin = CompiledPlugin::new(&engine, &fixture()).expect("compile");
    let started = std::time::Instant::now();
    let error = plugin
        .invoke(
            PluginHook::InferProjects,
            r#"{"root":".","SPIN":true}"#.into(),
            services(),
            Duration::from_millis(50),
        )
        .await
        .expect_err("spin must be interrupted");
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(1), "elapsed {elapsed:?}");
    assert!(
        format!("{error}").contains("deadline")
            || format!("{error}").contains("fuel"),
        "{error}"
    );
}
