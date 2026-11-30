//! The contract crate must not pull in a Wasm/JS engine.

use toml::Table;

const FORBIDDEN_PREFIXES: [&str; 8] = [
    "wasmtime", "wasmer", "rquickjs", "quickjs", "boa", "deno", "rusty_v8",
    "v8",
];
const ALLOWED: [&str; 14] = [
    "serde",
    "serde_json",
    "async-trait",
    "semver",
    "globset",
    "base64",
    "thiserror",
    "strum",
    "omni_plugin_configurations",
    "omni_configurations",
    "omni_task_output_logs",
    "omni_path_utils",
    "toml",
    "eyre",
];

fn deps() -> Vec<String> {
    let manifest = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/Cargo.toml"
    ))
    .unwrap();
    let root: Table = manifest.parse().unwrap();
    let mut out = Vec::new();
    for kind in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(table) = root.get(kind).and_then(|v| v.as_table()) {
            out.extend(table.keys().cloned());
        }
    }
    out
}

#[test]
fn no_engine_dependency() {
    let deps = deps();
    for dep in &deps {
        assert!(
            !FORBIDDEN_PREFIXES.iter().any(|p| dep.starts_with(p)),
            "forbidden engine dependency: {dep}"
        );
    }
}

#[test]
fn direct_dependencies_are_documented() {
    let unexpected: Vec<String> = deps()
        .into_iter()
        .filter(|d| !ALLOWED.contains(&d.as_str()))
        .collect();
    assert!(
        unexpected.is_empty(),
        "unexpected dependencies: {unexpected:?}"
    );
}
