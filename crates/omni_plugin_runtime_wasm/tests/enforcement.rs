#![cfg(feature = "wasm-rt")]

use std::path::PathBuf;
use std::time::Duration;

use omni_plugin_runtime_wasm::engine::{
    RuntimeError, WasmEngine, WasmEngineConfig,
};

fn fixture() -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/rust-guest/plugin.wasm");
    std::fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "missing fixture {}: {error}; run scripts/build-plugin-fixtures.sh",
            path.display()
        )
    })
}

#[test]
fn engine_compiles_a_component_with_the_expected_import_namespace() {
    let engine = WasmEngine::new(WasmEngineConfig::default()).expect("engine");
    let bytes = fixture();
    let component = engine.compile(&bytes).expect("component compiles");
    let imports: Vec<String> = component
        .component_type()
        .imports(engine.engine())
        .map(|(name, _)| name.to_string())
        .collect();
    assert!(
        imports
            .iter()
            .any(|name| name.contains("project-discovery")),
        "fixture imports should be visible: {imports:?}"
    );
}

#[test]
fn oversized_component_is_rejected_before_compilation() {
    let config = WasmEngineConfig {
        max_component_bytes: 16,
        attempt_deadline: Duration::from_millis(50),
        ..Default::default()
    };
    let engine = WasmEngine::new(config).expect("engine");
    let error = engine.compile(&fixture()).expect_err("oversized");
    assert!(matches!(
        error,
        RuntimeError::ComponentTooLarge { configured: 16, .. }
    ));
}

#[test]
fn engine_config_fingerprint_changes_with_limits() {
    let a = WasmEngineConfig::default();
    let mut b = a.clone();
    b.max_memory_bytes += 1;
    assert_ne!(a.fingerprint(), b.fingerprint());
}
