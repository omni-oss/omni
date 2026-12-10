//! P14.2: a no-native production root runs the committed Wasm fixture.

#![cfg(all(feature = "plugin-wasm-rt", not(target_os = "macos")))]

use omni_api::{OmniApi, ProjectListRequest};

fn containment_unsupported(error: &eyre::Report) -> bool {
    use omni_diagnostic::Diagnostic as _;
    error
        .downcast_ref::<omni_context::ContextError>()
        .and_then(|error| error.details())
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
async fn api_root_runs_external_fixture() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path());
    let api = OmniApi::builder()
        .root_dir(tmp.path())
        .with_setup(false)
        .build()
        .expect("api builds");
    let response = match api.project_list(ProjectListRequest::default()).await {
        Ok(response) => response,
        Err(error) if containment_unsupported(&error) => return,
        Err(error) => {
            panic!("no-native API loads the external fixture: {error:#}")
        }
    };
    assert!(
        response.iter().any(|project| project.name == "fixture"),
        "the guest did not contribute its inferred project: {response:?}"
    );
    let plugins = api.plugin_list().await.expect("plugin inspection");
    assert!(
        plugins
            .plugins
            .iter()
            .any(|plugin| plugin.canonical_name == "@fixture/wasm"),
        "the external fixture was not attached: {plugins:?}"
    );
}
