//! This crate is a leaf below `omni_configurations`; depending on it (or on a
//! plugin host crate) would create a cycle for future plugin configuration
//! work.
use toml::Table;

const FORBIDDEN: [&str; 3] =
    ["omni_configurations", "omni_plugin", "omni_plugin_host"];
const ALLOWED: [&str; 13] = [
    "omni_source_configurations",
    "omni_capabilities",
    "omni_path_utils",
    "serde",
    "schemars",
    "serde_json",
    "maps",
    "sets",
    "thiserror",
    "omni_diagnostic",
    "omni_codes",
    "serde_validate",
    "toml",
];
const KINDS: [&str; 3] =
    ["dependencies", "dev-dependencies", "build-dependencies"];

fn collect(table: &Table, workspace: &Table, out: &mut Vec<String>) {
    for kind in KINDS {
        let Some(deps) = table.get(kind).and_then(|v| v.as_table()) else {
            continue;
        };
        for (key, spec) in deps {
            let inherited =
                spec.get("workspace").and_then(|w| w.as_bool()) == Some(true);
            let package = |v: &toml::Value| {
                v.get("package")
                    .and_then(|p| p.as_str())
                    .map(str::to_string)
            };
            let resolved = package(spec)
                .or_else(|| {
                    inherited
                        .then(|| workspace.get(key.as_str()))
                        .flatten()
                        .and_then(package)
                })
                .unwrap_or_else(|| key.clone());
            out.push(resolved);
        }
    }
}

fn resolved_dependencies(
    manifest: &str,
    workspace_manifest: &str,
) -> Vec<String> {
    let root: Table = manifest.parse().expect("valid manifest");
    let ws_root: Table = workspace_manifest.parse().expect("valid manifest");
    let workspace = ws_root
        .get("workspace")
        .and_then(|w| w.get("dependencies"))
        .and_then(|d| d.as_table())
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    collect(&root, &workspace, &mut out);
    if let Some(targets) = root.get("target").and_then(|t| t.as_table()) {
        for target in targets.values().filter_map(|t| t.as_table()) {
            collect(target, &workspace, &mut out);
        }
    }
    out
}

fn violations(deps: &[String]) -> Vec<String> {
    deps.iter()
        .filter(|name| FORBIDDEN.iter().any(|f| name.starts_with(f)))
        .cloned()
        .collect()
}

fn manifest_and_workspace() -> (String, String) {
    let manifest = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/Cargo.toml"
    ))
    .unwrap();
    let root = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../Cargo.toml"
    ))
    .unwrap();
    (manifest, root)
}

#[test]
fn does_not_depend_on_omni_configurations_or_a_host() {
    let (manifest, root) = manifest_and_workspace();
    let deps = resolved_dependencies(&manifest, &root);
    assert_eq!(violations(&deps), Vec::<String>::new(), "{deps:?}");
}

#[test]
fn direct_dependencies_are_allowed() {
    let (manifest, root) = manifest_and_workspace();
    let deps = resolved_dependencies(&manifest, &root);
    let unexpected: Vec<&String> = deps
        .iter()
        .filter(|name| !ALLOWED.contains(&name.as_str()))
        .collect();
    assert!(
        unexpected.is_empty(),
        "crate has dependencies outside the documented allow-list: \
         {unexpected:?}"
    );
}

#[test]
fn catches_plain_dependency() {
    let m = "[dependencies]\nomni_configurations = { workspace = true }\n";
    let deps = resolved_dependencies(m, "");
    assert_eq!(violations(&deps), ["omni_configurations"]);
}

#[test]
fn catches_renamed_dependency() {
    let m = "[dependencies]\nconfig = { package = \"omni_configurations\", workspace = true }\n";
    let deps = resolved_dependencies(m, "");
    assert_eq!(violations(&deps), ["omni_configurations"]);
}

#[test]
fn catches_table_style_dependency() {
    let m = "[dependencies.omni_configurations]\nworkspace = true\n";
    let deps = resolved_dependencies(m, "");
    assert_eq!(violations(&deps), ["omni_configurations"]);
}

#[test]
fn catches_dev_build_and_target_tables() {
    let m = "[dev-dependencies]\nomni_plugin_x = \"1\"\n\
             [build-dependencies.omni_configurations]\nworkspace = true\n\
             [target.'cfg(unix)'.dependencies]\nc = { package = \"omni_plugin_host\", workspace = true }\n";
    let deps = resolved_dependencies(m, "");
    assert_eq!(violations(&deps).len(), 3);
}

#[test]
fn catches_inherited_dependency_renamed_in_workspace() {
    let ws = "[workspace.dependencies]\n\
              cfg = { package = \"omni_configurations\", path = \"x\" }\n";
    let m = "[dev-dependencies]\ncfg = { workspace = true }\n";
    let deps = resolved_dependencies(m, ws);
    assert_eq!(violations(&deps), ["omni_configurations"]);
}
