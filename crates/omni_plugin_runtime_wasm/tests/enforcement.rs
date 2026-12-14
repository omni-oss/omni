#![cfg(feature = "wasm-rt")]

use omni_plugin_runtime_wasm::engine::{WasmEngine, WasmEngineConfig};
use std::path::PathBuf;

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
fn engine_config_fingerprint_tracks_pooling_and_cancellation_tick() {
    let a = WasmEngineConfig::default();
    let mut pool = a.clone();
    pool.pool_size += 1;
    assert_ne!(a.fingerprint(), pool.fingerprint());
    let mut tick = a.clone();
    tick.epoch_tick = std::time::Duration::from_millis(20);
    assert_ne!(a.fingerprint(), tick.fingerprint());
}
