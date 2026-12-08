#![cfg(feature = "plugin")]

use omni_plugin_runtime_wasm::discovery::CompiledPlugin;
use omni_plugin_runtime_wasm::engine::{WasmEngine, WasmEngineConfig};

fn fixture_path() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures/rust-guest/plugin.wasm")
}

fn fixture() -> Vec<u8> {
    let path = fixture_path();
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

#[test]
fn runtime_parser_and_wasm_tools_validate_the_production_fixture() {
    let bytes = fixture();
    let engine = WasmEngine::new(WasmEngineConfig::default()).expect("engine");
    CompiledPlugin::new(&engine, &bytes)
        .expect("runtime parser accepts the fixture");

    let output = match std::process::Command::new("wasm-tools")
        .args([
            "validate",
            fixture_path().to_str().expect("fixture path is UTF-8"),
        ])
        .output()
    {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!(
                "skipping wasm-tools cross-check: wasm-tools is not installed"
            );
            return;
        }
        Err(error) => panic!("wasm-tools failed to start: {error}"),
    };
    assert!(
        output.status.success(),
        "wasm-tools validate rejected the fixture: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
