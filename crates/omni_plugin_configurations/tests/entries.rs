use omni_plugin_configurations::{
    PluginSourceConfiguration, validate_plugin_entries,
};

fn parse(json: &str) -> PluginSourceConfiguration {
    serde_json::from_str(json).expect("valid activation entry")
}

fn parse_err(json: &str) -> serde_json::Error {
    serde_json::from_str::<PluginSourceConfiguration>(json)
        .expect_err("entry must be rejected")
}

#[test]
fn section_5_builtin_entry_parses() {
    let entry = parse(
        r#"{"source":"builtin","name":"@omni/javascript","modules":{"project_discovery":{"options":{}}}}"#,
    );
    assert!(entry.is_builtin());
    assert!(entry.is_enabled());
    assert_eq!(entry.effective_id(), Some("@omni/javascript"));
    assert!(entry.base().id.is_none());
    assert!(
        entry
            .base()
            .modules
            .project_discovery
            .as_ref()
            .unwrap()
            .options
            .is_empty()
    );
}

#[test]
fn section_5_local_entry_defers_its_id() {
    let entry = parse(r#"{"source":"local","path":"./omni/plugins/company"}"#);
    assert!(!entry.is_builtin());
    assert!(entry.is_enabled());
    assert_eq!(entry.effective_id(), None);
}

#[test]
fn section_5_disabled_git_entry_keeps_alias_and_subdir() {
    let entry = parse(
        r#"{"id":"frontend","enabled":false,"source":"git","uri":"https://github.com/example/omni-frontend.git","rev":"0123456789abcdef0123456789abcdef01234567","subdir":"plugins/frontend"}"#,
    );
    assert!(!entry.is_enabled());
    assert_eq!(entry.effective_id(), Some("frontend"));
    assert!(entry.locator().starts_with("git "));
    assert!(entry.locator().ends_with("#plugins/frontend"));
}

#[test]
fn activation_rejects_an_unknown_top_level_field() {
    // The untagged outer enum reports a generic "did not match any variant"
    // error; actionable detail comes from static validation and the schema.
    let err = parse_err(r#"{"source":"builtin","name":"@x/y","nope":1}"#);
    assert!(err.to_string().contains("did not match"), "{err}");
}

#[test]
fn activation_rejects_an_unknown_shared_entry_field() {
    let err = parse_err(r#"{"source":"local","path":"./p","nope":1}"#);
    assert!(err.to_string().contains("did not match"), "{err}");
}

#[test]
fn activation_rejects_old_top_level_module_settings() {
    // R11 moved these inside `modules.project_discovery`; the old top-level
    // spellings must not silently parse as ignored fields.
    for json in [
        r#"{"source":"builtin","name":"@omni/javascript","options":{}}"#,
        r#"{"source":"builtin","name":"@omni/javascript","apply":["./a"]}"#,
        r#"{"source":"builtin","name":"@omni/javascript","inference_bindings":{"javascript":"frontend"}}"#,
    ] {
        let err = parse_err(json);
        assert!(
            err.to_string().contains("did not match")
                || err.to_string().contains("unknown field"),
            "{json}: {err}"
        );
    }
}

#[test]
fn activation_rejects_an_unknown_git_extra_field() {
    let err = parse_err(
        r#"{"source":"git","uri":"https://example.com/a.git","rev":"main","subdirectory":"plugins/x"}"#,
    );
    assert!(err.to_string().contains("did not match"), "{err}");
}

#[test]
fn a_local_entry_cannot_misparse_as_a_builtin() {
    assert!(parse_err(
        r#"{"source":"local","path":"./omni/plugins/company","name":"@example/company"}"#,
    )
    .to_string()
    .contains("did not match any variant"));
}

#[test]
fn malformed_source_tag_is_rejected() {
    assert!(
        parse_err(r#"{"source":"builtn","name":"@omni/rust"}"#)
            .to_string()
            .contains("did not match any variant")
    );
}

#[test]
fn git_subdir_glob_metacharacters_are_rejected() {
    for subdir in ["plugins/*", "plugins/[ab]", "plugins/{a,b}"] {
        let entry = parse(&format!(
            r#"{{"source":"git","uri":"https://example.com/a.git","rev":"main","subdir":"{subdir}"}}"#
        ));
        let err = validate_plugin_entries(&[entry])
            .expect_err("a git subdir is a literal directory");
        assert!(err.contains("subdir"), "{subdir}: {err}");
    }
}

#[test]
fn local_path_list_is_rejected() {
    let entry = parse(r#"{"source":"local","path":["./a"]}"#);
    let err = validate_plugin_entries(&[entry]).expect_err("list rejected");
    assert!(err.contains("single"), "{err}");
}

#[test]
fn local_multiple_paths_are_rejected() {
    let entry = parse(r#"{"source":"local","path":["./a","./b"]}"#);
    let err = validate_plugin_entries(&[entry]).expect_err("list rejected");
    assert!(err.contains("single"), "{err}");
}

#[test]
fn local_path_glob_metacharacters_are_rejected() {
    for path in ["./plugins/*", "./plugins/[a]", "./plugins/{a,b}"] {
        let entry = serde_json::from_str::<PluginSourceConfiguration>(
            &format!(r#"{{"source":"local","path":"{path}"}}"#),
        )
        .expect("structurally valid");
        let err = validate_plugin_entries(&[entry])
            .expect_err("discovery glob rejected");
        assert!(err.contains("glob"), "{path}: {err}");
    }
}

#[test]
fn git_locator_does_not_leak_credentials() {
    let entry = parse(
        r#"{"source":"git","uri":"https://user:secret@example.com/a.git?access_token=hidden#frag","rev":"main"}"#,
    );
    let locator = entry.locator();
    assert!(!locator.contains("user"), "{locator}");
    assert!(!locator.contains("secret"), "{locator}");
    assert!(!locator.contains("access_token"), "{locator}");
    assert!(!locator.contains("hidden"), "{locator}");
    assert!(!locator.contains("frag"), "{locator}");
    assert!(locator.contains("example.com/a.git"), "{locator}");
}

#[test]
fn duplicate_git_id_diagnostic_does_not_leak_credentials() {
    let entries = vec![
        parse(
            r#"{"id":"dup","source":"git","uri":"https://user:secret@example.com/a.git","rev":"main"}"#,
        ),
        parse(
            r#"{"id":"dup","source":"git","uri":"https://user:secret@example.com/a.git","rev":"dev"}"#,
        ),
    ];
    let err = validate_plugin_entries(&entries)
        .expect_err("duplicate explicit ids are rejected");
    assert!(!err.contains("secret"), "{err}");
    assert!(err.contains("example.com/a.git"), "{err}");
    assert!(err.contains("plugins[0]"), "{err}");
    assert!(err.contains("plugins[1]"), "{err}");
}

#[test]
fn duplicate_git_uri_with_distinct_ids_is_allowed() {
    let entries = vec![
        parse(
            r#"{"id":"one","source":"git","uri":"https://example.com/a.git","rev":"main"}"#,
        ),
        parse(
            r#"{"id":"two","source":"git","uri":"https://example.com/a.git","rev":"dev","subdir":"plugins/two"}"#,
        ),
    ];
    validate_plugin_entries(&entries).expect("distinct ids may share a URI");
}

#[test]
fn scoped_ids_are_preserved_verbatim() {
    let entry =
        parse(r#"{"id":"@scope/service","source":"local","path":"./p"}"#);
    assert_eq!(entry.effective_id(), Some("@scope/service"));
    validate_plugin_entries(&[entry]).expect("scoped id is valid");
}

#[test]
fn unqualified_alias_ids_are_accepted() {
    let entry = parse(r#"{"id":"frontend","source":"local","path":"./p"}"#);
    assert_eq!(entry.effective_id(), Some("frontend"));
    validate_plugin_entries(&[entry]).expect("unqualified id is valid");
}

#[test]
fn double_colon_is_reserved_in_ids_and_names() {
    let id = parse(r#"{"id":"a::b","source":"local","path":"./p"}"#);
    let err = validate_plugin_entries(&[id]).expect_err(":: reserved");
    assert!(err.contains("id"), "{err}");

    let name = parse(r#"{"source":"builtin","name":"@scope::name"}"#);
    let err = validate_plugin_entries(&[name]).expect_err(":: reserved");
    assert!(err.contains("name"), "{err}");
}

#[test]
fn empty_segments_are_rejected_in_ids_and_names() {
    for json in [
        r#"{"id":"","source":"local","path":"./p"}"#,
        r#"{"id":"@scope/","source":"local","path":"./p"}"#,
        r#"{"source":"builtin","name":"@omni/"}"#,
        r#"{"source":"builtin","name":"@/rust"}"#,
    ] {
        let entry = parse(json);
        assert!(
            validate_plugin_entries(&[entry]).is_err(),
            "must reject {json}"
        );
    }
}

#[test]
fn section_5_1_bindings_apply_and_options_parse() {
    let entries = vec![
        parse(
            r#"{"id":"frontend","source":"builtin","name":"@omni/javascript"}"#,
        ),
        parse(
            r#"{"id":"company","source":"local","path":"./plugins/company","modules":{"project_discovery":{"dependency_bindings":{"javascript":"frontend"},"apply":["./configs/company.omni.yaml"],"options":{"mode":"strict"}}}}"#,
        ),
    ];
    let consumer = &entries[1];
    let module = consumer
        .base()
        .modules
        .project_discovery
        .as_ref()
        .expect("project_discovery activation");
    assert_eq!(module.dependency_bindings["javascript"], "frontend");
    assert_eq!(module.apply, ["./configs/company.omni.yaml"]);
    assert_eq!(module.options["mode"], serde_json::json!("strict"));
    validate_plugin_entries(&entries).expect("a known binding target is valid");
}

#[test]
fn a_binding_to_an_unknown_external_id_is_deferred() {
    // An external inferred id is unknowable before its manifest is read (P09),
    // so a non-empty binding that matches no known id is deferred, not rejected.
    let entry = parse(
        r#"{"source":"local","path":"./p","modules":{"project_discovery":{"dependency_bindings":{"javascript":"inferred-later"}}}}"#,
    );
    validate_plugin_entries(&[entry]).expect("deferred external binding");
}

#[test]
fn builtin_explicit_id_is_the_effective_id() {
    let entry = parse(
        r#"{"id":"frontend","source":"builtin","name":"@omni/javascript"}"#,
    );
    assert_eq!(entry.effective_id(), Some("frontend"));
    assert_eq!(entry.canonical_name(), Some("@omni/javascript"));
}

#[test]
fn explicit_builtin_id_collides_with_another_entry() {
    let entries = vec![
        parse(r#"{"id":"dup","source":"builtin","name":"@omni/javascript"}"#),
        parse(r#"{"id":"dup","source":"local","path":"./p"}"#),
    ];
    let err = validate_plugin_entries(&entries)
        .expect_err("an explicit builtin id is an effective id");
    assert!(
        err.contains("plugins[0] (builtin @omni/javascript)"),
        "{err}"
    );
    assert!(err.contains("plugins[1] (local ./p)"), "{err}");
}

#[test]
fn binding_to_an_unknown_target_is_rejected_when_the_enabled_set_is_complete() {
    let entries = vec![
        parse(r#"{"source":"builtin","name":"@omni/javascript"}"#),
        parse(r#"{"id":"company","source":"local","path":"./company"}"#),
        parse(
            r#"{"id":"consumer","source":"local","path":"./consumer","modules":{"project_discovery":{"dependency_bindings":{"javascript":"nope"}}}}"#,
        ),
    ];
    let err = validate_plugin_entries(&entries)
        .expect_err("a complete enabled set makes `nope` unknown");
    assert!(err.contains("nope"), "{err}");
    assert!(err.contains("plugins[2] (local ./consumer)"), "{err}");
}

#[test]
fn binding_to_a_disabled_id_is_rejected() {
    let entries = vec![
        parse(r#"{"source":"builtin","name":"@omni/javascript"}"#),
        parse(
            r#"{"id":"off","enabled":false,"source":"builtin","name":"@omni/rust"}"#,
        ),
        parse(
            r#"{"id":"consumer","source":"local","path":"./consumer","modules":{"project_discovery":{"dependency_bindings":{"javascript":"off"}}}}"#,
        ),
    ];
    let err = validate_plugin_entries(&entries)
        .expect_err("a disabled id reserves nothing");
    assert!(err.contains("disabled"), "{err}");
    assert!(err.contains("off"), "{err}");
}

#[test]
fn binding_to_a_disabled_id_defers_when_the_enabled_set_is_incomplete() {
    let entries = vec![
        parse(
            r#"{"id":"off","enabled":false,"source":"builtin","name":"@omni/rust"}"#,
        ),
        // No explicit id: its manifest may infer `off`, so the set is incomplete.
        parse(r#"{"source":"local","path":"./external"}"#),
        parse(
            r#"{"id":"consumer","source":"local","path":"./consumer","modules":{"project_discovery":{"dependency_bindings":{"javascript":"off"}}}}"#,
        ),
    ];
    validate_plugin_entries(&entries)
        .expect("an incomplete enabled set defers a disabled target");
}

#[test]
fn binding_to_a_known_enabled_id_passes() {
    let entries = vec![
        parse(r#"{"source":"builtin","name":"@omni/javascript"}"#),
        parse(
            r#"{"id":"consumer","source":"local","path":"./consumer","modules":{"project_discovery":{"dependency_bindings":{"javascript":"@omni/javascript"}}}}"#,
        ),
    ];
    validate_plugin_entries(&entries).expect("a known enabled id is valid");
}

#[test]
fn empty_binding_slots_and_values_are_rejected() {
    for json in [
        r#"{"source":"local","path":"./p","modules":{"project_discovery":{"dependency_bindings":{"":"frontend"}}}}"#,
        r#"{"source":"local","path":"./p","modules":{"project_discovery":{"dependency_bindings":{"javascript":""}}}}"#,
        r#"{"source":"local","path":"./p","modules":{"project_discovery":{"dependency_bindings":{"javascript":"a::b"}}}}"#,
    ] {
        let entry = parse(json);
        assert!(
            validate_plugin_entries(&[entry]).is_err(),
            "must reject {json}"
        );
    }
}

#[test]
fn activation_module_key_is_closed() {
    let err = parse_err(
        r#"{"source":"local","path":"./p","modules":{"future_module":{}}}"#,
    );
    assert!(
        err.to_string().contains("did not match")
            || err.to_string().contains("unknown field"),
        "{err}"
    );
}

#[test]
fn activation_module_field_is_closed() {
    let err = parse_err(
        r#"{"source":"local","path":"./p","modules":{"project_discovery":{"nope":1}}}"#,
    );
    assert!(
        err.to_string().contains("did not match")
            || err.to_string().contains("unknown field"),
        "{err}"
    );
}

#[test]
fn dependency_bindings_are_validated_per_module() {
    let entries = vec![
        parse(r#"{"source":"builtin","name":"@omni/javascript"}"#),
        parse(
            r#"{"id":"consumer","source":"local","path":"./consumer","modules":{"project_discovery":{"dependency_bindings":{"javascript":"@omni/javascript"}}}}"#,
        ),
    ];
    validate_plugin_entries(&entries)
        .expect("a valid module dependency binding passes");
}

#[test]
fn activation_entries_round_trip_semantically() {
    let json = r#"{"source":"builtin","name":"@omni/javascript","modules":{"project_discovery":{"options":{},"apply":["./a"],"defaults":{"tasks":{}},"dependency_bindings":{"javascript":"frontend"}}}}"#;
    let parsed: PluginSourceConfiguration =
        serde_json::from_str(json).expect("valid");
    let serialized = serde_json::to_string(&parsed).expect("serializes");
    let reparsed: PluginSourceConfiguration =
        serde_json::from_str(&serialized).expect("round-trip parses");
    assert_eq!(parsed, reparsed);
}
