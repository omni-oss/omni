#![cfg(feature = "plugin")]

use std::sync::Arc;

use async_trait::async_trait;
use omni_plugin::{
    ExistsRequest, InferProjectsResponse, NeverCancelled, OwnedPluginServices,
    ProjectDiscoveryError, ReadObservation, ReadRequest, TrackedInputs,
};
use omni_plugin_configurations::PluginHook;
use omni_plugin_runtime_wasm::discovery::CompiledCache;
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

fn cache() -> CompiledCache {
    let config = WasmEngineConfig::default();
    CompiledCache::new(WasmEngine::new(config).expect("engine"))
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

fn services(inputs: Arc<dyn TrackedInputs>) -> OwnedPluginServices {
    OwnedPluginServices {
        inputs: Some(inputs),
        cancellation: Some(Arc::new(NeverCancelled)),
        ..Default::default()
    }
}

fn request(root: &str, declined: bool) -> String {
    if declined {
        format!(r#"{{"root":"{root}","DECLINE":true}}"#)
    } else {
        format!(r#"{{"root":"{root}"}}"#)
    }
}

#[tokio::test]
async fn fresh_and_reused_instances_and_retry_match() {
    let cache = cache();
    let plugin = cache.get_or_compile(&fixture()).expect("compile");
    let services = services(Arc::new(Inputs));

    let first = plugin
        .invoke(
            PluginHook::InferProjects,
            request(".", false),
            services.clone(),
        )
        .await
        .expect("first");
    let reused = plugin
        .invoke(
            PluginHook::InferProjects,
            request(".", false),
            services.clone(),
        )
        .await
        .expect("reused");
    assert_eq!(first, reused);

    let error = plugin
        .invoke(
            PluginHook::InferProjects,
            r#"{"root":".","TRAP":true}"#.into(),
            services.clone(),
        )
        .await
        .expect_err("trap");
    assert!(format!("{error}").contains("trap"), "{error}");

    let retried = plugin
        .invoke(PluginHook::InferProjects, request(".", false), services)
        .await
        .expect("engine is usable after a trap");
    assert_eq!(first, retried);
    assert_eq!(cache.len(), 1);
}

#[tokio::test]
async fn guest_switches_exercise_empty_claims_read_and_exists() {
    let cache = cache();
    let plugin = cache.get_or_compile(&fixture()).expect("compile");
    let services = services(Arc::new(Inputs));

    let empty = plugin
        .invoke(
            PluginHook::InferProjects,
            r#"{"root":".","EMPTY":true}"#.into(),
            services.clone(),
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
            .invoke(PluginHook::InferProjects, request, services.clone())
            .await
            .unwrap_or_else(|error| panic!("{switch}: {error}"));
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
