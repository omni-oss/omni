//! The contract crate must not pull in a Wasm/JS engine.

use std::collections::HashSet;
use std::process::Command;

use toml::Table;

const FORBIDDEN_PREFIXES: [&str; 8] = [
    "wasmtime", "wasmer", "rquickjs", "quickjs", "boa", "deno", "rusty_v8",
    "v8",
];
const ALLOWED: [&str; 19] = [
    "serde",
    "serde_validate",
    "serde_json",
    "async-trait",
    "semver",
    "globset",
    "base64",
    "thiserror",
    "strum",
    "omni_plugin_configurations",
    "omni_command_config",
    "omni_configurations",
    "omni_config_types",
    "omni_retry_config",
    "omni_task_output_logs",
    "omni_path_utils",
    "config_utils",
    "toml",
    // Dev-only: the contract digest guard (`tests/contract_guards.rs`).
    "sha2",
];

fn collect(table: &Table, out: &mut Vec<String>) {
    for (key, value) in table {
        out.push(key.clone());
        if let Some(package) = value
            .as_table()
            .and_then(|entry| entry.get("package"))
            .and_then(|package| package.as_str())
        {
            out.push(package.to_owned());
        }
    }
}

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
            collect(table, &mut out);
        }
    }
    if let Some(targets) = root.get("target").and_then(|v| v.as_table()) {
        for target in targets.values().filter_map(|v| v.as_table()) {
            for kind in
                ["dependencies", "dev-dependencies", "build-dependencies"]
            {
                if let Some(table) = target.get(kind).and_then(|v| v.as_table())
                {
                    collect(table, &mut out);
                }
            }
        }
    }
    out
}

fn is_forbidden(name: &str) -> bool {
    FORBIDDEN_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

#[test]
fn no_engine_dependency() {
    let deps = deps();
    for dep in &deps {
        assert!(!is_forbidden(dep), "forbidden engine dependency: {dep}");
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
    assert!(
        !deps().iter().any(|dep| dep == "serde_with"),
        "serde_with must not be a direct dependency"
    );
}

#[test]
fn resolved_graph_has_no_engine() {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let output = Command::new(cargo)
        .args(["tree", "-p", "omni_plugin", "--offline", "--prefix", "none"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut names = HashSet::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if let Some(name) = line.split_whitespace().next() {
            names.insert(name.to_owned());
        }
    }
    assert!(names.contains("omni_plugin"));
    for name in names {
        assert!(!is_forbidden(&name), "forbidden engine dependency: {name}");
    }
}
