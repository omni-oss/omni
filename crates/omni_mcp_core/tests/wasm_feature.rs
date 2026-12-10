//! P14.2: the MCP per-`working_dir` context path runs the committed Wasm
//! fixture in a no-native build.

#![cfg(all(feature = "plugin-wasm-rt", not(target_os = "macos")))]

use std::sync::Arc;

use omni_context::Context;
use omni_plugin_runtime_wasm::discovery::WasmExternalPluginLoader;
use omni_tracing_subscriber::TracingConfig;
use system_traits::impls::RealSys;

fn containment_unsupported(error: &omni_context::ContextError) -> bool {
    use omni_diagnostic::Diagnostic as _;
    error
        .details()
        .and_then(|details| details.get("causes").cloned())
        .and_then(|causes| causes.as_array().cloned())
        .is_some_and(|causes| {
            causes.iter().any(|cause| {
                cause.get("code").and_then(|code| code.as_str())
                    == Some("input_view.containment_unsupported")
            })
        })
}

fn fixture() -> Vec<u8> {
    std::fs::read(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(
            "../omni_plugin_runtime_wasm/fixtures/rust-guest/plugin.wasm",
        ),
    )
    .expect("committed Wasm fixture")
}

fn workspace(root: &std::path::Path) {
    std::fs::write(
        root.join("workspace.omni.yaml"),
        "projects:\n  - solo/**\nplugins:\n  - source: local\n    path: ./plugin\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("solo")).unwrap();
    std::fs::write(root.join("solo/package.json"), "{}").unwrap();
    let plugin = root.join("plugin");
    std::fs::create_dir_all(&plugin).unwrap();
    std::fs::write(
        plugin.join("plugin.omni.yaml"),
        r#"
name: "@fixture/wasm"
version: "0.1.0"
protocol: "0.1.0"
runtime: wasm
entry: plugin.wasm
modules:
  project_discovery:
    api: "0.1.0"
    hooks:
      - infer-projects
    discovery:
      markers:
        - package.json
"#,
    )
    .unwrap();
    std::fs::write(plugin.join("plugin.wasm"), fixture()).unwrap();
}

#[tokio::test]
async fn working_dir_runs_external_fixture() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path());
    let sys = RealSys;
    let ctx = Context::new_with_working_dir(
        sys.clone(),
        "dev",
        tmp.path(),
        false,
        ".omni",
        None,
        &TracingConfig::disabled(),
        None,
        Some(tmp.path().to_path_buf()),
    )
    .unwrap()
    .with_builtin_plugin_discovery()
    .unwrap();
    let loader = Arc::new(WasmExternalPluginLoader::new(sys));
    let loaded = match ctx
        .with_external_plugin_registration_source(loader)
        .unwrap()
        .into_loaded()
        .await
    {
        Ok(loaded) => loaded,
        Err(error) if containment_unsupported(&error) => return,
        Err(error) => {
            panic!("no-native MCP context loads the external fixture: {error}")
        }
    };
    assert!(loaded.has_plugin_discovery());
    assert!(
        loaded
            .projects()
            .iter()
            .any(|project| project.name == "fixture"),
        "the guest did not contribute its inferred project"
    );
    let inspection = loaded.plugin_inspection().expect("inspection data");
    assert!(
        inspection
            .activations
            .iter()
            .any(|activation| activation.canonical_name == "@fixture/wasm"),
        "the external fixture was not attached"
    );
}
