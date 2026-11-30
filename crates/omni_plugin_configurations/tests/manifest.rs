use omni_plugin_configurations::{
    ParticipationMode, ParticipationRoots, PluginHook, PluginManifest,
    PluginRuntime,
};

fn parse(json: &str) -> PluginManifest {
    serde_json::from_str(json).expect("valid manifest")
}

fn validate_err(json: &str) -> String {
    let manifest = parse(json);
    manifest
        .validate()
        .expect_err("manifest must fail validation")
        .to_string()
}

const SECTION_5: &str = r#"{
  "name": "@example/company",
  "version": "0.1.0",
  "protocol": ">=0.1.0, <0.2.0",
  "runtime": "wasm",
  "entry": "./dist/plugin.wasm",
  "capabilities": [
    {
      "name": "project_discovery",
      "api": ">=0.1.0, <0.2.0",
      "required": true,
      "requires_features": [],
      "hooks": ["on-workspace", "filter-candidates", "infer-roots", "resolve-dependencies"],
      "claims": {
        "publishes": ["package-identity"],
        "consumes": []
      }
    }
  ],
  "discovery": {
    "markers": ["company.project.json"],
    "inputs": {
      "include": ["@project/company.project.json", "@workspace/company.workspace.json"],
      "exclude": []
    }
  }
}"#;

#[test]
fn section_5_external_manifest_parses_and_validates() {
    let manifest = parse(SECTION_5);
    assert_eq!(manifest.name, "@example/company");
    assert_eq!(manifest.runtime, PluginRuntime::Wasm);
    assert_eq!(manifest.capabilities.len(), 1);
    assert_eq!(
        manifest.capabilities[0].hooks,
        vec![
            PluginHook::OnWorkspace,
            PluginHook::FilterCandidates,
            PluginHook::InferRoots,
            PluginHook::ResolveDependencies,
        ]
    );
    manifest.validate().expect("§5 manifest is valid");
}

#[test]
fn section_5_manifest_round_trips_semantically() {
    let manifest = parse(SECTION_5);
    let serialized = serde_json::to_string(&manifest).expect("serializes");
    let reparsed: PluginManifest =
        serde_json::from_str(&serialized).expect("round-trip parses");
    assert_eq!(manifest, reparsed);
}

#[test]
fn inference_dependencies_parse() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["inference_dependencies"] =
        serde_json::json!({"javascript": {"plugin": "@omni/javascript"}});
    let manifest: PluginManifest =
        serde_json::from_value(value).expect("valid manifest");
    manifest
        .validate()
        .expect("dependency declaration is valid");
    assert_eq!(
        manifest.inference_dependencies["javascript"].plugin,
        "@omni/javascript"
    );
}

#[test]
fn bindings_must_name_declared_slots_and_valid_targets() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["inference_dependencies"] =
        serde_json::json!({"javascript": {"plugin": "@omni/javascript"}});
    let manifest: PluginManifest =
        serde_json::from_value(value).expect("valid manifest");

    let mut bindings = maps::Map::default();
    bindings.insert("javascript".to_string(), "frontend".to_string());
    manifest
        .validate_bindings(&bindings)
        .expect("a declared slot with a valid alias");

    bindings.insert("nope".to_string(), "frontend".to_string());
    let err = manifest
        .validate_bindings(&bindings)
        .expect_err("an undeclared slot is rejected");
    assert!(err.to_string().contains("nope"), "{err}");

    let mut bindings = maps::Map::default();
    bindings.insert("javascript".to_string(), "a::b".to_string());
    let err = manifest
        .validate_bindings(&bindings)
        .expect_err("a reserved target is rejected");
    assert!(err.to_string().contains("a::b"), "{err}");
}

#[test]
fn manifest_rejects_unknown_top_level_field() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["nope"] = serde_json::json!(true);
    let err = serde_json::from_value::<PluginManifest>(value)
        .expect_err("unknown manifest field");
    assert!(err.to_string().contains("unknown field"), "{err}");
}

#[test]
fn manifest_rejects_unknown_capability_field() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["capabilities"][0]["nope"] = serde_json::json!(true);
    let err = serde_json::from_value::<PluginManifest>(value)
        .expect_err("unknown capability field");
    assert!(err.to_string().contains("unknown field"), "{err}");
}

#[test]
fn manifest_rejects_unknown_claims_field() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["capabilities"][0]["claims"]["nope"] = serde_json::json!(true);
    let err = serde_json::from_value::<PluginManifest>(value)
        .expect_err("unknown claims field");
    assert!(err.to_string().contains("unknown field"), "{err}");
}

#[test]
fn manifest_rejects_unknown_discovery_field() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["discovery"]["nope"] = serde_json::json!(true);
    let err = serde_json::from_value::<PluginManifest>(value)
        .expect_err("unknown discovery field");
    assert!(err.to_string().contains("unknown field"), "{err}");
}

#[test]
fn manifest_rejects_unknown_discovery_inputs_field() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["discovery"]["inputs"]["nope"] = serde_json::json!(true);
    let err = serde_json::from_value::<PluginManifest>(value)
        .expect_err("unknown inputs field");
    assert!(err.to_string().contains("unknown field"), "{err}");
}

fn with_participation(participation: serde_json::Value) -> String {
    serde_json::to_string(&serde_json::json!({
        "name": "@example/company",
        "version": "0.1.0",
        "protocol": ">=0.1.0, <0.2.0",
        "runtime": "wasm",
        "entry": "./dist/plugin.wasm",
        "capabilities": [{
            "name": "project_discovery",
            "api": ">=0.1.0, <0.2.0",
            "hooks": ["resolve-dependencies"],
            "participation": participation,
        }],
    }))
    .unwrap()
}

#[test]
fn resolution_only_participation_parses_and_validates() {
    let manifest = parse(&with_participation(serde_json::json!({
        "mode": "resolution-only",
        "roots": "all-approved",
    })));
    let participation =
        manifest.capabilities[0].participation.as_ref().unwrap();
    assert_eq!(participation.mode, ParticipationMode::ResolutionOnly);
    assert_eq!(participation.roots, Some(ParticipationRoots::AllApproved));
    manifest.validate().expect("resolution-only is valid");
}

#[test]
fn resolution_only_requires_resolve_dependencies() {
    let json = with_participation(serde_json::json!({
        "mode": "resolution-only",
        "roots": "marked",
    }))
    .replace("resolve-dependencies", "infer-roots");
    let err = validate_err(&json);
    assert!(err.contains("resolve-dependencies"), "{err}");
}

#[test]
fn resolution_only_forbids_infer_roots() {
    let json = with_participation(serde_json::json!({
        "mode": "resolution-only",
        "roots": "marked",
    }))
    .replace(
        r#""hooks":["resolve-dependencies"]"#,
        r#""hooks":["resolve-dependencies","infer-roots"]"#,
    );
    let err = validate_err(&json);
    assert!(err.contains("infer-roots"), "{err}");
}

#[test]
fn resolution_only_requires_roots() {
    let err = validate_err(&with_participation(serde_json::json!({
        "mode": "resolution-only",
    })));
    assert!(err.contains("roots"), "{err}");
}

#[test]
fn absent_participation_is_ordinary_inference() {
    let value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    assert!(value["capabilities"][0].get("participation").is_none());
    let manifest: PluginManifest =
        serde_json::from_value(value).expect("valid manifest");
    assert!(manifest.capabilities[0].participation.is_none());
    manifest
        .validate()
        .expect("ordinary inference is the default");
}

#[test]
fn participation_roots_are_a_closed_enum() {
    let err = serde_json::from_str::<PluginManifest>(&with_participation(
        serde_json::json!({"mode": "resolution-only", "roots": "some"}),
    ))
    .expect_err("unknown roots mode");
    assert!(err.to_string().contains("unknown variant"), "{err}");
}

#[test]
fn entry_must_be_artifact_relative() {
    for entry in [
        "/abs/plugin.wasm",
        "../plugin.wasm",
        "dist/../plugin.wasm",
        "a\0b",
    ] {
        let mut value: serde_json::Value =
            serde_json::from_str(SECTION_5).unwrap();
        value["entry"] = serde_json::json!(entry);
        let manifest: PluginManifest =
            serde_json::from_value(value).expect("structurally valid");
        let err = manifest.validate().expect_err("entry must be relative");
        assert!(err.to_string().contains("entry"), "{entry}: {err}");
    }
}

#[test]
fn empty_protocol_and_api_are_rejected() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["protocol"] = serde_json::json!("");
    let manifest: PluginManifest =
        serde_json::from_value(value).expect("structurally valid");
    assert!(manifest.validate().is_err());

    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["capabilities"][0]["api"] = serde_json::json!("");
    let manifest: PluginManifest =
        serde_json::from_value(value).expect("structurally valid");
    assert!(manifest.validate().is_err());
}

#[test]
fn discovery_markers_are_literal_filenames() {
    for marker in ["*.json", "dir/marker.json", "/abs.json", "..", ""] {
        let mut value: serde_json::Value =
            serde_json::from_str(SECTION_5).unwrap();
        value["discovery"]["markers"] = serde_json::json!([marker]);
        let manifest: PluginManifest =
            serde_json::from_value(value).expect("structurally valid");
        let err = manifest
            .validate()
            .expect_err("marker must be a literal filename");
        assert!(err.to_string().contains("marker"), "{marker}: {err}");
    }
}

#[test]
fn discovery_inputs_must_be_rooted() {
    for input in [
        "package.json",
        "/abs/package.json",
        "@other/package.json",
        "@project/../package.json",
        "@workspace/./package.json",
    ] {
        let mut value: serde_json::Value =
            serde_json::from_str(SECTION_5).unwrap();
        value["discovery"]["inputs"]["include"] = serde_json::json!([input]);
        let manifest: PluginManifest =
            serde_json::from_value(value).expect("structurally valid");
        let err = manifest
            .validate()
            .expect_err("input must be rooted at @project or @workspace");
        assert!(err.to_string().contains("include"), "{input}: {err}");
    }
}

#[test]
fn inference_dependency_plugin_names_are_validated() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["inference_dependencies"] =
        serde_json::json!({"javascript": {"plugin": "@scope::name"}});
    let manifest: PluginManifest =
        serde_json::from_value(value).expect("structurally valid");
    let err = manifest
        .validate()
        .expect_err("inference dependency names follow the plugin grammar");
    assert!(err.to_string().contains("inference"), "{err}");
}
