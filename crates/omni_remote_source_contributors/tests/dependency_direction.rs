//! The source resolver must stay below the plugin host.

#[test]
fn does_not_depend_on_the_plugin_host() {
    let manifest = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/Cargo.toml"
    ))
    .unwrap();
    assert!(
        !manifest.contains("omni_plugin_host"),
        "plugin source resolution must not depend on omni_plugin_host"
    );
}
