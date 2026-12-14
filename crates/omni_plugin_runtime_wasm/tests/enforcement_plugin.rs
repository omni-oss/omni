#![cfg(feature = "plugin")]

//! Cooperative cancellation and recovery of normal hook execution.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use omni_plugin::{
    Cancellation, ExistsRequest, NeverCancelled, OwnedPluginServices,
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

#[derive(Default)]
struct TestCancellation {
    cancelled: AtomicBool,
    notify: tokio::sync::Notify,
}

impl TestCancellation {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.notify.notify_one();
    }
}

#[async_trait]
impl Cancellation for TestCancellation {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    async fn cancelled(&self) {
        if !self.is_cancelled() {
            self.notify.notified().await;
        }
    }
}

fn services(cancellation: Arc<dyn Cancellation>) -> OwnedPluginServices {
    OwnedPluginServices {
        inputs: Some(Arc::new(Inputs)),
        cancellation: Some(cancellation),
        ..Default::default()
    }
}

async fn invoke(
    plugin: &CompiledPlugin,
    request: &str,
    cancellation: Arc<dyn Cancellation>,
) -> Result<String, String> {
    plugin
        .invoke(
            PluginHook::InferProjects,
            request.to_owned(),
            services(cancellation),
        )
        .await
        .map_err(|error| error.to_string())
}

async fn assert_usable(plugin: &CompiledPlugin) {
    let value = invoke(plugin, r#"{"root":"."}"#, Arc::new(NeverCancelled))
        .await
        .expect("engine is usable after cancellation");
    assert!(value.contains("fixture"), "{value}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancellation_interrupts_an_infinite_guest_and_engine_recovers() {
    let plugin = Arc::new(plugin());
    let cancellation = Arc::new(TestCancellation::default());
    let invoke_plugin = Arc::clone(&plugin);
    let invoke_cancellation = Arc::clone(&cancellation);
    let invocation = tokio::spawn(async move {
        invoke(
            &invoke_plugin,
            r#"{"root":".","SPIN":true}"#,
            invoke_cancellation,
        )
        .await
    });

    tokio::time::sleep(Duration::from_millis(50)).await;
    let started = Instant::now();
    cancellation.cancel();
    let error = invocation
        .await
        .expect("invocation task")
        .expect_err("cancelled guest must stop");
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(error.to_lowercase().contains("cancel"), "{error}");
    assert_usable(&plugin).await;
}

#[tokio::test]
async fn engine_is_usable_after_a_guest_trap() {
    let plugin = plugin();
    let error = invoke(
        &plugin,
        r#"{"root":".","TRAP":true}"#,
        Arc::new(NeverCancelled),
    )
    .await
    .expect_err("trap");
    assert!(error.to_lowercase().contains("trap"), "{error}");
    assert_usable(&plugin).await;
}
