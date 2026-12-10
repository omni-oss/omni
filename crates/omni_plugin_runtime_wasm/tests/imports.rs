#![cfg(feature = "plugin")]

use std::sync::Arc;

use omni_plugin_runtime_wasm::discovery::{
    CompiledCache, CompiledPlugin, HOOKS_INTERFACE, HOST_FUNCTIONS,
    HOST_INTERFACE, WasmProjectDiscovery,
};
use omni_plugin_runtime_wasm::engine::{
    RuntimeError, WasmEngine, WasmEngineConfig,
};

fn fixture_path(name: &str) -> std::path::PathBuf {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if name.starts_with("rust-guest/") {
        root.join("fixtures").join(name)
    } else {
        root.join("tests/fixtures").join(name)
    }
}

fn read_fixture(name: &str) -> Vec<u8> {
    let path = fixture_path(name);
    std::fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "missing fixture {}: {error}; run scripts/build-plugin-fixtures.sh",
            path.display()
        )
    })
}

fn engine() -> WasmEngine {
    WasmEngine::new(WasmEngineConfig::default()).expect("engine")
}

fn compiled(bytes: &[u8]) -> Result<CompiledPlugin, RuntimeError> {
    CompiledPlugin::new(&engine(), bytes)
}

#[test]
fn production_guest_imports_only_authorized_names() {
    let engine = engine();
    let plugin =
        CompiledPlugin::new(&engine, &read_fixture("rust-guest/plugin.wasm"))
            .expect("compile");
    let type_ = plugin.component().component_type();
    let imports: Vec<String> = type_
        .imports(engine.engine())
        .map(|(n, _)| n.to_string())
        .collect();
    assert_eq!(imports, vec![HOST_INTERFACE.to_owned()]);
    let exports: Vec<String> = type_
        .exports(engine.engine())
        .map(|(n, _)| n.to_string())
        .collect();
    assert_eq!(exports, vec![HOOKS_INTERFACE.to_owned()]);
}

#[test]
fn wasi_and_unknown_imports_are_rejected() {
    for (fixture, interface) in [
        (
            "imports/wasi-guest/wasi-guest.wasm",
            "wasi:io/streams@0.2.0",
        ),
        (
            "imports/unknown-guest/unknown-guest.wasm",
            "omni:project-discovery/unknown@0.1.0",
        ),
    ] {
        let error = compiled(&read_fixture(fixture)).expect_err(fixture);
        assert!(
            matches!(error, RuntimeError::InvalidImport(_)),
            "{fixture}: {error}"
        );
        let message = error.to_string();
        assert!(
            message.contains("unauthorized component import"),
            "{fixture}: {message}"
        );
        assert!(
            message.contains(interface),
            "{fixture} did not name {interface}: {message}"
        );
    }
}

#[test]
fn extra_authorized_interface_function_is_rejected() {
    let error = compiled(&read_fixture(
        "imports/extra-host-guest/extra-host-guest.wasm",
    ))
    .expect_err("extra host function must be rejected");
    assert!(matches!(error, RuntimeError::InvalidImport(_)), "{error}");
    assert!(error.to_string().contains("evil"), "{error}");
}

#[test]
fn conformance_world_is_rejected_by_export_name() {
    let error = compiled(&read_fixture("conformance-guest/conformance.wasm"))
        .expect_err("conformance world must be rejected");
    assert!(matches!(error, RuntimeError::InvalidImport(_)), "{error}");
    assert!(error.to_string().contains("conformance"), "{error}");
}

#[test]
fn authorized_exports_are_accepted_and_manifest_subset_registers() {
    let bytes = read_fixture("rust-guest/plugin.wasm");
    compiled(&bytes).expect("production guest is accepted");

    let config = WasmEngineConfig::default();
    let cache = Arc::new(CompiledCache::new(
        engine(),
        4,
        config.max_retained_component_bytes as usize,
    ));
    let plugin = Arc::new(WasmProjectDiscovery::new(
        Arc::clone(&cache),
        Arc::from(bytes),
    ));
    let manifest: omni_plugin_configurations::PluginManifest =
        serde_json::from_value(serde_json::json!({
            "name": "@fixture/subset",
            "version": "0.1.0",
            "protocol": "0.1.0",
            "runtime": "wasm",
            "entry": "plugin.wasm",
            "modules": {
                "project_discovery": {
                    "api": "0.1.0",
                    "hooks": ["infer-projects", "observe", "on-workspace"]
                }
            }
        }))
        .expect("manifest");
    let handlers = plugin.handlers(&manifest);
    assert!(handlers.on_workspace.is_some());
    assert!(handlers.infer_projects.is_some());
    assert!(handlers.observe.is_some());
    assert!(handlers.filter_candidates.is_none());
    assert!(handlers.resolve_dependencies.is_none());
}

#[test]
fn authorized_host_functions_are_exactly_the_capability_groups() {
    assert_eq!(
        HOST_FUNCTIONS,
        &[
            "read",
            "exists",
            "list-index",
            "claims",
            "catalog",
            "final-projects"
        ]
    );
}

#[test]
fn toolchain_pins_match() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_manifest =
        std::fs::read_to_string(root.join("../..").join("Cargo.toml"))
            .expect("workspace Cargo.toml");
    assert!(
        workspace_manifest.contains("wasmtime = { version = \"=50.0.4\""),
        "workspace does not pin wasmtime 50.0.4"
    );
    let guest =
        std::fs::read_to_string(root.join("fixtures/rust-guest/Cargo.toml"))
            .expect("guest Cargo.toml");
    assert!(
        guest.contains("version = \"=0.63.0\""),
        "guest does not pin wit-bindgen 0.63.0"
    );
    let output = std::process::Command::new("wasm-tools")
        .arg("--version")
        .output();
    match output {
        Ok(output) if output.status.success() => {
            let version = String::from_utf8_lossy(&output.stdout);
            assert!(
                version.contains("1.263.0"),
                "wasm-tools is not pinned: {version}"
            );
        }
        _ if std::env::var_os("CI").is_some() && !cfg!(windows) => {
            panic!("wasm-tools 1.263.0 is required in CI")
        }
        _ => eprintln!("skipping wasm-tools version check: not installed"),
    }
}

#[test]
fn runtime_parser_and_wasm_tools_validate_the_production_fixture() {
    let bytes = read_fixture("rust-guest/plugin.wasm");
    compiled(&bytes).expect("runtime parser accepts the fixture");

    let output = std::process::Command::new("wasm-tools")
        .args([
            "validate",
            fixture_path("rust-guest/plugin.wasm")
                .to_str()
                .expect("fixture path is UTF-8"),
        ])
        .output();
    match output {
        Ok(output) => assert!(
            output.status.success(),
            "wasm-tools validate rejected the fixture: {}",
            String::from_utf8_lossy(&output.stderr)
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if std::env::var_os("CI").is_some() && !cfg!(windows) {
                panic!("wasm-tools 1.263.0 is required in CI");
            }
            eprintln!("skipping wasm-tools cross-check: not installed");
        }
        Err(error) => panic!("wasm-tools failed to start: {error}"),
    }
}
