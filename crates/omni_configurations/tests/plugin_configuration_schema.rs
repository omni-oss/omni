//! The `plugins` workspace key is additive: the generated schema gains the
//! `plugins` property and the plugin source definition, and nothing else in the
//! pre-existing workspace schema changes. See
//! `tests/snapshots/workspace_schema_baseline.json`.
use std::collections::BTreeSet;

use omni_configurations::{
    PluginSourceConfiguration, WorkspaceConfiguration, validate_plugin_entries,
};
use schemars::schema_for;
use serde_json::{Value, json};

fn error_chain(error: &dyn std::error::Error) -> String {
    let mut chain = String::new();
    let mut source = Some(error);
    while let Some(error) = source {
        chain.push_str(&format!("{error}\n"));
        source = error.source();
    }
    chain
}

// ── Schema helpers ──────────────────────────────────────────────────────────

/// Rebuilds a JSON value with every object's keys sorted, so comparisons do not
/// depend on `$defs`/property insertion order.
fn canonical(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: serde_json::Map<String, Value> = map
                .iter()
                .map(|(k, v)| (k.clone(), canonical(v)))
                .collect::<std::collections::BTreeMap<_, _>>()
                .into_iter()
                .collect();
            Value::Object(sorted)
        }
        Value::Array(items) => {
            Value::Array(items.iter().map(canonical).collect())
        }
        other => other.clone(),
    }
}

fn workspace_schema() -> Value {
    serde_json::to_value(schema_for!(WorkspaceConfiguration))
        .expect("schema serializes")
}

fn baseline_schema() -> Value {
    serde_json::from_str(include_str!(
        "snapshots/workspace_schema_baseline.json"
    ))
    .expect("baseline snapshot parses")
}

fn object_keys(value: &Value, pointer: &str) -> BTreeSet<String> {
    value
        .pointer(pointer)
        .and_then(Value::as_object)
        .unwrap_or_else(|| panic!("{pointer} is an object"))
        .keys()
        .cloned()
        .collect()
}

// ── Workspace defaults and entries ──────────────────────────────────────────

fn parse_workspace(plugins: Value) -> Result<WorkspaceConfiguration, String> {
    serde_json::from_value(json!({
        "projects": [],
        "plugins": plugins,
    }))
    .map_err(|err| err.to_string())
}

#[test]
fn plugins_default_to_an_empty_list() {
    let cfg: WorkspaceConfiguration =
        serde_json::from_str(r#"{"projects":[]}"#).unwrap();
    assert!(cfg.plugins.is_empty());

    // Like `tools`, `plugins: []` is part of the serialized default shape.
    let value = serde_json::to_value(&cfg).unwrap();
    assert_eq!(value["plugins"], json!([]));
    assert_eq!(value["tools"], json!([]));
}

#[test]
fn a_listed_entry_enables_by_default() {
    let cfg = parse_workspace(json!([
        {"source": "builtin", "name": "@omni/javascript"}
    ]))
    .expect("valid");
    assert!(cfg.plugins[0].is_enabled());
    assert_eq!(cfg.plugins[0].effective_id(), Some("@omni/javascript"));
}

#[test]
fn enabled_false_disables_without_reserving_an_id() {
    let cfg = parse_workspace(json!([
        {"id": "dup", "enabled": false, "source": "builtin", "name": "@omni/javascript"},
        {"id": "dup", "source": "builtin", "name": "@omni/rust"}
    ]))
    .expect("a disabled entry does not reserve its id");
    assert!(!cfg.plugins[0].is_enabled());
    assert!(cfg.plugins[1].is_enabled());
}

#[test]
fn duplicate_enabled_explicit_ids_name_both_locations() {
    let err = parse_workspace(json!([
        {"id": "dup", "source": "local", "path": "./a"},
        {"id": "dup", "source": "local", "path": "./b"}
    ]))
    .expect_err("duplicate enabled ids are rejected");
    assert!(err.contains("plugins[0] (local ./a)"), "{err}");
    assert!(err.contains("plugins[1] (local ./b)"), "{err}");
    assert!(err.contains("id"), "{err}");
}

#[test]
fn an_explicit_id_colliding_with_a_builtin_is_rejected() {
    let err = parse_workspace(json!([
        {"source": "builtin", "name": "@omni/javascript"},
        {"id": "@omni/javascript", "source": "local", "path": "./p"}
    ]))
    .expect_err("explicit vs builtin collision");
    assert!(
        err.contains("plugins[0] (builtin @omni/javascript)"),
        "{err}"
    );
    assert!(err.contains("plugins[1] (local ./p)"), "{err}");
}

#[test]
fn duplicate_builtin_names_are_rejected() {
    let err = parse_workspace(json!([
        {"source": "builtin", "name": "@omni/rust"},
        {"source": "builtin", "name": "@omni/rust"}
    ]))
    .expect_err("builtin vs builtin collision");
    assert!(err.contains("plugins[0] (builtin @omni/rust)"), "{err}");
    assert!(err.contains("plugins[1] (builtin @omni/rust)"), "{err}");
}

#[test]
fn scoped_and_unqualified_ids_are_preserved() {
    let cfg = parse_workspace(json!([
        {"id": "@scope/service", "source": "local", "path": "./a"},
        {"id": "frontend", "source": "local", "path": "./b"}
    ]))
    .expect("valid ids");
    assert_eq!(cfg.plugins[0].effective_id(), Some("@scope/service"));
    assert_eq!(cfg.plugins[1].effective_id(), Some("frontend"));
}

#[test]
fn double_colon_is_rejected_in_ids_and_names() {
    let id = parse_workspace(json!([
        {"id": "a::b", "source": "local", "path": "./p"}
    ]))
    .expect_err(":: is reserved");
    assert!(id.contains("id"), "{id}");

    let name = parse_workspace(json!([
        {"source": "builtin", "name": "@scope::name"}
    ]))
    .expect_err(":: is reserved");
    assert!(name.contains("name"), "{name}");
}

#[test]
fn a_local_path_list_is_rejected_through_the_workspace_key() {
    let err = parse_workspace(json!([
        {"source": "local", "path": ["./a", "./b"]}
    ]))
    .expect_err("a plugin local path is one directory");
    assert!(err.contains("plugins[0] (local"), "{err}");
    assert!(err.contains("single"), "{err}");
}

#[test]
fn duplicate_git_uris_are_allowed_with_distinct_ids() {
    parse_workspace(json!([
        {"id": "one", "source": "git", "uri": "https://example.com/a.git", "rev": "main"},
        {"id": "two", "source": "git", "uri": "https://example.com/a.git", "rev": "dev", "subdir": "plugins/two"}
    ]))
    .expect("plugin activations may share a repository URI");
}

#[test]
fn the_section_5_workspace_parses() {
    let cfg = section_5_workspace();
    assert_eq!(cfg.plugins.len(), 4);
    assert!(cfg.plugins[0].is_builtin());
    assert_eq!(cfg.plugins[0].effective_id(), Some("@omni/javascript"));
    assert!(cfg.plugins[1].is_builtin());
    assert_eq!(cfg.plugins[1].effective_id(), Some("@omni/rust"));
    assert!(!cfg.plugins[2].is_builtin());
    assert_eq!(cfg.plugins[2].effective_id(), None, "external id deferred");
    assert_eq!(cfg.plugins[3].effective_id(), Some("frontend"));
    assert!(!cfg.plugins[3].is_enabled());
}

fn section_5_workspace() -> WorkspaceConfiguration {
    serde_json::from_str(
        r#"{
            "projects": {
                "include": ["crates/**", "packages/**"],
                "exclude": ["**/fixtures/**"]
            },
            "plugins": [
                {"source": "builtin", "name": "@omni/javascript", "modules": {"project_discovery": {"options": {}}}},
                {"source": "builtin", "name": "@omni/rust", "modules": {"project_discovery": {"options": {}}}},
                {"source": "local", "path": "./omni/plugins/company"},
                {"id": "frontend", "enabled": false, "source": "git",
                 "uri": "https://github.com/example/omni-frontend.git",
                 "rev": "0123456789abcdef0123456789abcdef01234567",
                 "subdir": "plugins/frontend"}
            ]
        }"#,
    )
    .expect("§5 workspace parses")
}

#[test]
fn the_section_5_workspace_round_trips_semantically() {
    let cfg = section_5_workspace();
    let serialized = serde_json::to_string(&cfg).expect("serializes");
    let reparsed: WorkspaceConfiguration =
        serde_json::from_str(&serialized).expect("round-trip parses");
    assert_eq!(cfg, reparsed);
}

// ── Schema baseline ────────────────────────────────────────────────────────

#[test]
fn loading_a_workspace_file_reports_both_duplicate_locations() {
    use std::path::Path;

    use system_traits::{FsCreateDirAll as _, FsWrite, impls::InMemorySys};

    let sys = InMemorySys::default();
    sys.fs_create_dir_all(Path::new("ws"))
        .expect("create workspace dir");
    sys.fs_write(
        Path::new("ws/workspace.omni.yaml"),
        r#"projects: ["."]
plugins:
  - id: dup
    source: builtin
    name: "@omni/javascript"
  - id: dup
    source: local
    path: ./x
"#,
    )
    .expect("write workspace");

    let err =
        WorkspaceConfiguration::load(Path::new("ws/workspace.omni.yaml"), &sys)
            .expect_err("duplicate ids are rejected at load");
    let chain = error_chain(&err);
    assert!(chain.contains("plugins[0]"), "{chain}");
    assert!(chain.contains("plugins[1]"), "{chain}");
}

#[test]
fn a_non_plugin_parse_error_is_not_masked_by_plugin_validation() {
    use std::path::Path;

    use system_traits::{FsCreateDirAll as _, FsWrite, impls::InMemorySys};

    let sys = InMemorySys::default();
    sys.fs_create_dir_all(Path::new("bad"))
        .expect("create workspace dir");
    sys.fs_write(
        Path::new("bad/workspace.omni.yaml"),
        r#"projects: 42
plugins:
  - id: dup
    source: builtin
    name: "@omni/javascript"
  - id: dup
    source: local
    path: ./x
"#,
    )
    .expect("write workspace");

    let err = WorkspaceConfiguration::load(
        Path::new("bad/workspace.omni.yaml"),
        &sys,
    )
    .expect_err("the invalid projects value is reported");
    let chain = error_chain(&err);
    assert!(chain.contains("projects"), "{chain}");
    assert!(
        !chain.contains("Duplicate plugin effective id"),
        "an unrelated parse error must not be masked: {chain}"
    );
}

#[test]
fn the_schema_only_adds_the_plugins_property() {
    let actual = workspace_schema();
    let baseline = baseline_schema();

    let baseline_props = object_keys(&baseline, "/properties");
    let actual_props = object_keys(&actual, "/properties");
    assert_eq!(
        &actual_props - &baseline_props,
        BTreeSet::from(["plugins".to_string()]),
        "the only new workspace property is `plugins`"
    );

    for key in &baseline_props {
        assert_eq!(
            canonical(&actual["properties"][key]),
            canonical(&baseline["properties"][key]),
            "existing property `{key}` changed"
        );
    }
}

#[test]
fn the_schema_only_adds_the_plugin_source_definitions() {
    let actual = workspace_schema();
    let baseline = baseline_schema();

    let baseline_defs = object_keys(&baseline, "/$defs");
    let actual_defs = object_keys(&actual, "/$defs");
    assert_eq!(
        &actual_defs - &baseline_defs,
        BTreeSet::from([
            "PluginActivationModules".to_string(),
            "PluginSourceConfiguration".to_string(),
            "ProjectDiscoveryModuleActivation".to_string(),
        ]),
        "new $defs must be exactly the plugin activation shapes"
    );

    for key in &baseline_defs {
        assert_eq!(
            canonical(&actual["$defs"][key]),
            canonical(&baseline["$defs"][key]),
            "existing definition `{key}` changed"
        );
    }
}

#[test]
fn the_activation_module_shapes_are_closed() {
    let actual = workspace_schema();

    for definition in [
        "PluginActivationModules",
        "ProjectDiscoveryModuleActivation",
    ] {
        assert_eq!(
            actual["$defs"][definition]["additionalProperties"],
            json!(false),
            "`{definition}` must be closed"
        );
    }

    let modules = &actual["$defs"]["PluginActivationModules"]["properties"]["project_discovery"];
    assert!(
        modules
            .to_string()
            .contains("#/$defs/ProjectDiscoveryModuleActivation"),
        "the module activation is a closed struct, not an open map: {modules}"
    );
}

#[test]
fn the_schema_root_is_unchanged_except_properties_and_defs() {
    let actual = workspace_schema();
    let baseline = baseline_schema();

    let mut actual_root = actual.clone();
    let mut baseline_root = baseline.clone();
    for key in ["properties", "$defs"] {
        actual_root.as_object_mut().unwrap().remove(key);
        baseline_root.as_object_mut().unwrap().remove(key);
    }
    assert_eq!(
        canonical(&actual_root),
        canonical(&baseline_root),
        "the root schema outside `properties`/`$defs` must be unchanged"
    );
}

#[test]
fn each_plugin_source_arm_is_closed_and_inlines_the_shared_fields() {
    let actual = workspace_schema();
    let def = &actual["$defs"]["PluginSourceConfiguration"];
    let arms = def["oneOf"].as_array().expect("oneOf arms");
    assert_eq!(arms.len(), 3, "builtin, local and git arms");

    for arm in arms {
        assert_eq!(
            arm["additionalProperties"],
            json!(false),
            "every source arm is closed"
        );
        let props = arm["properties"].as_object().expect("arm properties");
        for field in ["source", "id", "enabled", "modules"] {
            assert!(
                props.contains_key(field),
                "arm {arm:?} should inline `{field}`"
            );
        }
    }
}

#[test]
fn the_schema_advertises_a_single_local_path_string() {
    let actual = workspace_schema();
    let def = &actual["$defs"]["PluginSourceConfiguration"];
    let local = def["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|arm| arm["properties"]["source"]["const"] == "local")
        .expect("local arm");
    assert_eq!(local["properties"]["path"]["type"], json!("string"));
    assert!(
        local["required"]
            .as_array()
            .unwrap()
            .contains(&json!("path"))
    );

    let git = def["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|arm| arm["properties"]["source"]["const"] == "git")
        .expect("git arm");
    assert!(git["properties"].get("subdir").is_some());
    assert!(
        !git["required"]
            .as_array()
            .unwrap()
            .contains(&json!("subdir")),
        "subdir is optional"
    );

    let builtin = def["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|arm| arm["properties"]["source"]["const"] == "builtin")
        .expect("builtin arm");
    assert!(builtin["properties"].get("name").is_some());
}

#[test]
fn the_plugins_property_references_the_hand_written_definition() {
    let actual = workspace_schema();
    assert_eq!(
        actual["properties"]["plugins"]["items"]["$ref"],
        json!("#/$defs/PluginSourceConfiguration")
    );
}

#[test]
fn schema_and_serde_narrow_local_paths_intentionally() {
    // The published schema advertises `local.path` as a string. Serde still
    // accepts the shared `SingleOrMany` wire shape (so the source type stays
    // shared), and validation rejects the list form. The narrowing is
    // deliberate: a plugin path is exactly one literal directory.
    let entry: PluginSourceConfiguration =
        serde_json::from_str(r#"{"source":"local","path":["./a"]}"#)
            .expect("the shared wire type accepts a one-element list");
    let err = validate_plugin_entries(&[entry])
        .expect_err("validation rejects the list form");
    assert!(err.contains("single"), "{err}");

    let schema = workspace_schema();
    let path = &schema["$defs"]["PluginSourceConfiguration"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|arm| arm["properties"]["source"]["const"] == "local")
        .unwrap()["properties"]["path"];
    assert_eq!(path["type"], json!("string"));
}
