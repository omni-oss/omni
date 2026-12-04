use omni_plugin_configurations::{
    DependencyRead, DependencyReadDetail, DependencyReadKind,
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
  "modules": {
    "project_discovery": {
      "api": ">=0.1.0, <0.2.0",
      "required": true,
      "requires_features": [],
      "hooks": ["on-workspace", "filter-candidates", "infer-projects", "resolve-dependencies"],
      "claims": {
        "publishes": ["package-identity"],
        "consumes": []
      },
      "discovery": {
        "markers": ["company.project.json"],
        "inputs": {
          "include": ["@project/company.project.json", "@workspace/company.workspace.json"],
          "exclude": []
        }
      }
    }
  }
}"#;

#[test]
fn section_5_external_manifest_parses_and_validates() {
    let manifest = parse(SECTION_5);
    assert_eq!(manifest.name, "@example/company");
    assert_eq!(manifest.runtime, PluginRuntime::Wasm);
    let module = manifest
        .modules
        .project_discovery
        .as_ref()
        .expect("project_discovery module");
    assert_eq!(
        module.hooks,
        vec![
            PluginHook::OnWorkspace,
            PluginHook::FilterCandidates,
            PluginHook::InferProjects,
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
fn modules_are_required() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value.as_object_mut().unwrap().remove("modules");
    let err = serde_json::from_value::<PluginManifest>(value)
        .expect_err("missing `modules` must fail to load");
    assert!(err.to_string().contains("modules"), "{err}");
}

#[test]
fn unknown_module_key_is_rejected() {
    // `package_systems` used to live under `modules`; it is now a module field
    // and must not be accepted as a sibling module entry.
    for key in ["future_module", "package_systems"] {
        let mut value: serde_json::Value =
            serde_json::from_str(SECTION_5).unwrap();
        value["modules"][key] = serde_json::json!({});
        let err = serde_json::from_value::<PluginManifest>(value)
            .expect_err("the modules struct is closed");
        assert!(err.to_string().contains("unknown field"), "{key}: {err}");
    }
}

#[test]
fn unknown_module_field_is_rejected() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["modules"]["project_discovery"]["nope"] = serde_json::json!(true);
    let err = serde_json::from_value::<PluginManifest>(value)
        .expect_err("module fields are closed");
    assert!(err.to_string().contains("unknown field"), "{err}");
}

#[test]
fn dependencies_parse_under_the_module() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["modules"]["project_discovery"]["dependencies"] =
        serde_json::json!({"javascript": {"plugin": "@omni/javascript"}});
    let manifest: PluginManifest =
        serde_json::from_value(value).expect("valid manifest");
    manifest
        .validate()
        .expect("dependency declaration is valid");
    let dependency = &manifest
        .modules
        .project_discovery
        .as_ref()
        .unwrap()
        .dependencies["javascript"];
    assert_eq!(dependency.plugin, "@omni/javascript");
    assert_eq!(dependency.read.grants(), (true, false));
}

#[test]
fn omitted_read_grants_claims_only() {
    let manifest = manifest_with_dependency(
        serde_json::json!({"plugin": "@omni/javascript"}),
    );
    let dependency = dependency(&manifest);
    assert_eq!(dependency.read.grants(), (true, false));
    manifest.validate().expect("omitted read is claims-only");
}

#[test]
fn read_all_grants_both() {
    let manifest = manifest_with_dependency(
        serde_json::json!({"plugin": "@omni/javascript", "read": "all"}),
    );
    let dependency = dependency(&manifest);
    assert_eq!(
        dependency.read,
        DependencyRead::All(DependencyReadKind::All)
    );
    assert_eq!(dependency.read.grants(), (true, true));
    manifest.validate().expect("read: all is valid");
}

#[test]
fn detailed_read_and_all_have_the_same_resolved_identity() {
    let detailed = manifest_with_dependency(serde_json::json!({
        "plugin": "@omni/javascript",
        "read": {"claims": true, "contributions": true},
    }));
    let all = manifest_with_dependency(
        serde_json::json!({"plugin": "@omni/javascript", "read": "all"}),
    );
    assert_eq!(
        dependency(&detailed).read.grants(),
        dependency(&all).read.grants()
    );
    detailed.validate().expect("detailed grants are valid");
}

#[test]
fn explicit_all_false_read_is_rejected() {
    let manifest = manifest_with_dependency(
        serde_json::json!({"plugin": "@omni/javascript", "read": {}}),
    );
    let err = manifest
        .validate()
        .expect_err("an all-false read object is not a dependency")
        .to_string();
    assert!(err.contains("all-false"), "{err}");
}

#[test]
fn read_null_is_rejected() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["modules"]["project_discovery"]["dependencies"] = serde_json::json!({"javascript": {"plugin": "@omni/javascript", "read": null}});
    serde_json::from_value::<PluginManifest>(value)
        .expect_err("read: null must be rejected; omit the field");
}

#[test]
fn contributions_read_requires_infer_projects() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["modules"]["project_discovery"]["hooks"] =
        serde_json::json!(["on-workspace", "resolve-dependencies"]);
    value["modules"]["project_discovery"]["dependencies"] = serde_json::json!({
        "javascript": {
            "plugin": "@omni/javascript",
            "read": {"claims": true, "contributions": true},
        }
    });
    let manifest: PluginManifest =
        serde_json::from_value(value).expect("structurally valid");
    let err = manifest
        .validate()
        .expect_err("contribution reads require infer-projects")
        .to_string();
    assert!(err.contains("infer-projects"), "{err}");
}

#[test]
fn claims_only_detailed_read_is_valid_without_infer_projects() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["modules"]["project_discovery"]["hooks"] =
        serde_json::json!(["on-workspace", "resolve-dependencies"]);
    value["modules"]["project_discovery"]["dependencies"] = serde_json::json!({
        "javascript": {
            "plugin": "@omni/javascript",
            "read": {"claims": true},
        }
    });
    let manifest: PluginManifest =
        serde_json::from_value(value).expect("structurally valid");
    manifest.validate().expect("claims-only read is valid");
}

fn manifest_with_dependency(dependency: serde_json::Value) -> PluginManifest {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["modules"]["project_discovery"]["dependencies"] =
        serde_json::json!({"javascript": dependency});
    serde_json::from_value(value).expect("structurally valid manifest")
}

fn dependency(
    manifest: &PluginManifest,
) -> &omni_plugin_configurations::ModuleDependency {
    &manifest
        .modules
        .project_discovery
        .as_ref()
        .expect("project_discovery module")
        .dependencies["javascript"]
}

#[test]
fn bindings_must_name_declared_slots_and_valid_targets() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["modules"]["project_discovery"]["dependencies"] =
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
fn manifest_rejects_unknown_claims_field() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["modules"]["project_discovery"]["claims"]["nope"] =
        serde_json::json!(true);
    let err = serde_json::from_value::<PluginManifest>(value)
        .expect_err("unknown claims field");
    assert!(err.to_string().contains("unknown field"), "{err}");
}

#[test]
fn manifest_rejects_unknown_discovery_field() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["modules"]["project_discovery"]["discovery"]["nope"] =
        serde_json::json!(true);
    let err = serde_json::from_value::<PluginManifest>(value)
        .expect_err("unknown discovery field");
    assert!(err.to_string().contains("unknown field"), "{err}");
}

#[test]
fn manifest_rejects_unknown_discovery_inputs_field() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["modules"]["project_discovery"]["discovery"]["inputs"]["nope"] =
        serde_json::json!(true);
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
        "modules": {
            "project_discovery": {
                "api": ">=0.1.0, <0.2.0",
                "hooks": ["resolve-dependencies"],
                "participation": participation,
            }
        },
    }))
    .unwrap()
}

#[test]
fn resolution_only_participation_parses_and_validates() {
    let manifest = parse(&with_participation(serde_json::json!({
        "mode": "resolution-only",
        "roots": "all-approved",
    })));
    let participation = manifest
        .modules
        .project_discovery
        .as_ref()
        .unwrap()
        .participation
        .as_ref()
        .unwrap();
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
    .replace("resolve-dependencies", "infer-projects");
    let err = validate_err(&json);
    assert!(err.contains("resolve-dependencies"), "{err}");
}

#[test]
fn resolution_only_forbids_infer_projects() {
    let json = with_participation(serde_json::json!({
        "mode": "resolution-only",
        "roots": "marked",
    }))
    .replace(
        r#""hooks":["resolve-dependencies"]"#,
        r#""hooks":["resolve-dependencies","infer-projects"]"#,
    );
    let err = validate_err(&json);
    assert!(err.contains("infer-projects"), "{err}");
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
    assert!(
        value["modules"]["project_discovery"]
            .get("participation")
            .is_none()
    );
    let manifest: PluginManifest =
        serde_json::from_value(value).expect("valid manifest");
    assert!(
        manifest
            .modules
            .project_discovery
            .as_ref()
            .unwrap()
            .participation
            .is_none()
    );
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
    value["modules"]["project_discovery"]["api"] = serde_json::json!("");
    let manifest: PluginManifest =
        serde_json::from_value(value).expect("structurally valid");
    assert!(manifest.validate().is_err());
}

#[test]
fn discovery_markers_are_literal_filenames() {
    for marker in ["*.json", "dir/marker.json", "/abs.json", "..", ""] {
        let mut value: serde_json::Value =
            serde_json::from_str(SECTION_5).unwrap();
        value["modules"]["project_discovery"]["discovery"]["markers"] =
            serde_json::json!([marker]);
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
        value["modules"]["project_discovery"]["discovery"]["inputs"]["include"] =
            serde_json::json!([input]);
        let manifest: PluginManifest =
            serde_json::from_value(value).expect("structurally valid");
        let err = manifest
            .validate()
            .expect_err("input must be rooted at @project or @workspace");
        assert!(err.to_string().contains("include"), "{input}: {err}");
    }
}

#[test]
fn dependency_plugin_names_are_validated() {
    let manifest =
        manifest_with_dependency(serde_json::json!({"plugin": "@scope::name"}));
    let err = manifest
        .validate()
        .expect_err("dependency names follow the plugin grammar");
    assert!(err.to_string().contains("scope::name"), "{err}");
}

#[test]
fn dependency_slots_must_not_be_empty() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["modules"]["project_discovery"]["dependencies"] =
        serde_json::json!({"": {"plugin": "@omni/javascript"}});
    let manifest: PluginManifest =
        serde_json::from_value(value).expect("structurally valid");
    let err = manifest
        .validate()
        .expect_err("empty dependency slots are rejected");
    assert!(err.to_string().contains("slot"), "{err}");
}

#[test]
fn read_detail_defaults_both_grants_to_false() {
    let detail: DependencyReadDetail =
        serde_json::from_str("{}").expect("empty detail object parses");
    assert!(!detail.claims);
    assert!(!detail.contributions);
    assert_eq!(DependencyRead::Detailed(detail).grants(), (false, false));
}

fn with_package_systems(package_systems: serde_json::Value) -> PluginManifest {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["modules"]["project_discovery"]["package_systems"] = package_systems;
    serde_json::from_value(value).expect("structurally valid manifest")
}

fn module_package_systems(
    manifest: &PluginManifest,
) -> &omni_plugin_configurations::PackageSystems {
    &manifest
        .modules
        .project_discovery
        .as_ref()
        .expect("project_discovery module")
        .package_systems
}

#[test]
fn package_systems_are_optional_and_default_empty() {
    let manifest = parse(SECTION_5);
    assert!(module_package_systems(&manifest).is_empty());

    let empty = with_package_systems(serde_json::json!({}));
    assert!(module_package_systems(&empty).is_empty());
    empty.validate().expect("an empty object means no systems");
}

#[test]
fn package_systems_parse_core_and_owned_extensions() {
    let manifest = with_package_systems(serde_json::json!({
        "publishes": ["npm", "cargo", "@example/company:python"],
        "consumes": ["npm", "@other/plugin:ruby"],
    }));
    let systems = module_package_systems(&manifest);
    assert_eq!(systems.publishes.len(), 3);
    assert_eq!(systems.consumes.len(), 2);
    manifest
        .validate()
        .expect("owned extension and cross-namespace consumes are valid");
}

#[test]
fn an_unowned_published_extension_is_a_load_error() {
    let manifest = with_package_systems(serde_json::json!({
        "publishes": ["@acme/tooling:python"],
    }));
    let err = manifest
        .validate()
        .expect_err("only the canonical owner may publish an extension")
        .to_string();
    assert!(err.contains("@acme/tooling:python"), "{err}");
    assert!(err.contains("@example/company"), "{err}");
}

#[test]
fn an_unscoped_name_cannot_own_a_scoped_extension() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["name"] = serde_json::json!("acme");
    value["modules"]["project_discovery"]["package_systems"] =
        serde_json::json!({ "publishes": ["@acme/tooling:python"] });
    let manifest: PluginManifest =
        serde_json::from_value(value).expect("structurally valid");
    let err = manifest
        .validate()
        .expect_err("an unscoped name cannot own an @scope extension")
        .to_string();
    assert!(err.contains("@acme/tooling:python"), "{err}");
}

#[test]
fn extension_ownership_is_case_sensitive() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["name"] = serde_json::json!("@acme/tooling");
    value["modules"]["project_discovery"]["package_systems"] =
        serde_json::json!({ "publishes": ["@Acme/tooling:python"] });
    let manifest: PluginManifest =
        serde_json::from_value(value).expect("structurally valid");
    let err = manifest
        .validate()
        .expect_err("extension ownership compares UTF-8 bytes exactly")
        .to_string();
    assert!(err.contains("@Acme/tooling:python"), "{err}");
    assert!(
        err.contains("@acme/tooling"),
        "the diagnostic names the canonical owner: {err}"
    );
}

#[test]
fn an_activation_alias_or_different_name_cannot_own_an_extension() {
    // Ownership is the manifest's canonical `name`; an activation `id` or a
    // different canonical name never becomes the extension owner.
    for manifest_name in ["@example/renamed", "@example/effective-alias"] {
        let mut value: serde_json::Value =
            serde_json::from_str(SECTION_5).unwrap();
        value["name"] = serde_json::json!(manifest_name);
        value["modules"]["project_discovery"]["package_systems"] =
            serde_json::json!({ "publishes": ["@example/company:python"] });
        let manifest: PluginManifest =
            serde_json::from_value(value).expect("structurally valid");
        let err = manifest
            .validate()
            .expect_err("only the canonical manifest name owns an extension")
            .to_string();
        assert!(err.contains("@example/company:python"), "{err}");
    }
}

#[test]
fn consumes_may_name_another_plugins_extension() {
    let manifest = with_package_systems(serde_json::json!({
        "consumes": ["@acme/tooling:python"],
    }));
    manifest.validate().expect("consumes is not owner-checked");
}

#[test]
fn package_systems_null_is_rejected() {
    let mut value: serde_json::Value = serde_json::from_str(SECTION_5).unwrap();
    value["modules"]["project_discovery"]["package_systems"] =
        serde_json::json!(null);
    serde_json::from_value::<PluginManifest>(value)
        .expect_err("package_systems: null is not an empty declaration");
}

#[test]
fn null_package_system_lists_are_rejected() {
    for field in ["publishes", "consumes"] {
        let mut value: serde_json::Value =
            serde_json::from_str(SECTION_5).unwrap();
        value["modules"]["project_discovery"]["package_systems"] =
            serde_json::json!({ field: null });
        serde_json::from_value::<PluginManifest>(value)
            .expect_err("null publishes/consumes is not empty");
    }
}

#[test]
fn malformed_package_system_ids_are_rejected_at_load() {
    for value in [
        "python",
        "@acme/tooling::python",
        "@acme/tooling:python:extra",
        "@acme/python:UPPER",
        "@acme/python:",
        "@acme//python",
    ] {
        let mut manifest: serde_json::Value =
            serde_json::from_str(SECTION_5).unwrap();
        manifest["modules"]["project_discovery"]["package_systems"] =
            serde_json::json!({ "publishes": [value] });
        assert!(
            serde_json::from_value::<PluginManifest>(manifest).is_err(),
            "must reject {value:?}"
        );
    }
}

#[test]
fn old_top_level_manifest_keys_are_rejected() {
    for key in ["capabilities", "inference_dependencies", "discovery"] {
        let mut value: serde_json::Value =
            serde_json::from_str(SECTION_5).unwrap();
        value[key] = serde_json::json!({});
        let err = serde_json::from_value::<PluginManifest>(value)
            .expect_err("the manifest struct is closed");
        assert!(err.to_string().contains("unknown field"), "{key}: {err}");
    }
}

#[test]
fn contributions_only_read_is_valid_with_infer_projects() {
    let manifest = manifest_with_dependency(serde_json::json!({
        "plugin": "@omni/javascript",
        "read": {"contributions": true},
    }));
    assert_eq!(dependency(&manifest).read.grants(), (false, true));
    manifest
        .validate()
        .expect("contributions-only is a valid grant with infer-projects");
}
