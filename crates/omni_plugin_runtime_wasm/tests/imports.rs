#![cfg(feature = "plugin")]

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

#[test]
fn production_component_imports_only_the_authorized_namespace() {
    let engine = WasmEngine::new(WasmEngineConfig::default()).expect("engine");
    let plugin = CompiledPlugin::new(&engine, &fixture()).expect("compile");
    let imports: Vec<String> = plugin
        .component()
        .component_type()
        .imports(engine.engine())
        .map(|(name, _)| name.to_string())
        .collect();
    assert!(!imports.is_empty(), "fixture must exercise a host import");
    for name in imports {
        assert!(
            name.starts_with("omni:project-discovery/"),
            "unexpected import {name}"
        );
    }
}
