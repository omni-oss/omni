//! P04.5: activation composition under ordered precedence, project-root
//! dependencies, and whole-value override records.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use omni_configurations::{
    CacheEnabledSource, FieldPath, LoadedLayer, TaskDependencyConfiguration,
};
use omni_plugin::ProjectRootId;
use omni_plugin_host::{
    ActivationContribution, ComposedContribution, CompositionError,
    compose_activations, compose_project, resolve_root_dependencies,
};
use omni_types::OmniPath;
use omni_types::TaskOrigin;
use serde_json::{Value, json};

fn activation(
    name: &str,
    canonical: &str,
    value: Value,
) -> ActivationContribution {
    ActivationContribution {
        activation: name.into(),
        canonical_name: canonical.into(),
        contribution: serde_json::from_value(value).unwrap(),
    }
}

fn composed(
    contributions: Vec<ActivationContribution>,
) -> ComposedContribution {
    ComposedContribution::new(
        ProjectRootId::try_from("packages/web".to_string()).unwrap(),
        contributions,
    )
}

fn explicit(json: &str) -> LoadedLayer {
    LoadedLayer::from_file(
        OmniPath::new("packages/web/project.omni.yaml"),
        OmniPath::new("packages/web"),
        serde_json::from_str(json).unwrap(),
    )
}

fn project(
    value: Value,
    explicit_layers: Vec<LoadedLayer>,
) -> omni_configurations::Composed {
    compose_project(
        &composed(vec![activation(
            "frontend",
            "@omni/javascript",
            value.clone(),
        )]),
        &OmniPath::new("packages/web"),
        explicit_layers,
    )
    .unwrap()
}

fn two(frontend: Value, native: Value) -> ComposedContribution {
    composed(vec![
        activation("frontend", "@omni/javascript", frontend),
        activation("native", "@omni/rust", native),
    ])
}

#[test]
fn finalized_tasks_carry_the_activation_origin() {
    let frontend = json!({
        "name": "web",
        "tasks": {"build": {"exec": {"kind": "shell", "shell": "frontend"}}}
    });
    let native = json!({
        "name": "web",
        "tasks": {"build": {"exec": {"kind": "shell", "shell": "native"}}}
    });
    let p = compose_project(
        &two(frontend, native),
        &OmniPath::new("packages/web"),
        vec![explicit(r#"{"name":"web","tasks":{"build":{"alias":"frontend::build"},"lint":{"exec":"echo lint"}}}"#)],
    )
    .unwrap();
    let finalized = p.layer.finalize_composed().unwrap();
    assert_eq!(
        finalized.task_origins["frontend::build"],
        TaskOrigin::Plugin {
            activation: "frontend".into()
        }
    );
    assert_eq!(
        finalized.task_origins["native::build"],
        TaskOrigin::Plugin {
            activation: "native".into()
        }
    );
    assert_eq!(finalized.task_origins["lint"], TaskOrigin::Explicit);
}

#[test]
fn c12_the_later_activation_wins_project_fields_and_tasks_stay_scoped() {
    let frontend = json!({
        "name": "web",
        "description": "web frontend",
        "env": {"vars": {"MODE": "frontend"}},
        "tasks": {"build": {"exec": {"kind": "shell", "shell": "frontend"}}}
    });
    let native = json!({
        "name": "web",
        "description": "web native",
        "env": {"vars": {"MODE": "native"}},
        "tasks": {"build": {"exec": {"kind": "shell", "shell": "native"}}}
    });
    let p = compose_project(
        &two(frontend.clone(), native.clone()),
        &OmniPath::new("packages/web"),
        vec![explicit(
            r#"{"name":"web","tasks":{"build":{"alias":"frontend::build"}}}"#,
        )],
    )
    .unwrap();
    let finalized = p.layer.finalize_composed().unwrap();
    assert_eq!(finalized.config.description.as_deref(), Some("web native"));
    assert_eq!(
        serde_json::to_value(&finalized.config.env.vars).unwrap()["MODE"],
        "native"
    );
    assert_eq!(
        finalized.config.tasks.as_map()["frontend::build"].exec,
        Some(omni_command_config::CommandConfig::Shell("frontend".into()))
    );
    assert_eq!(
        finalized.config.tasks.as_map()["native::build"].exec,
        Some(omni_command_config::CommandConfig::Shell("native".into()))
    );
    assert_eq!(finalized.aliases.resolve("build"), Some("frontend::build"));

    let reversed = compose_project(
        &two(native, frontend),
        &OmniPath::new("packages/web"),
        vec![explicit(
            r#"{"name":"web","tasks":{"build":{"alias":"frontend::build"}}}"#,
        )],
    )
    .unwrap()
    .layer
    .finalize_composed()
    .unwrap();
    assert_eq!(reversed.config.description.as_deref(), Some("web frontend"));
    assert_eq!(
        serde_json::to_value(&reversed.config.env.vars).unwrap()["MODE"],
        "frontend"
    );
}

#[test]
fn c04_whole_project_dependency_lists_replace_and_are_masked_by_explicit_replace()
 {
    let frontend = json!({"name":"web","dependencies":[{"project_root":"packages/a"},{"project_root":"packages/b"}]});
    let native = json!({"name":"web","dependencies":[{"project_root":"packages/b"},{"project_root":"packages/c"}]});
    let activated = compose_activations(
        &two(frontend.clone(), native.clone()),
        &OmniPath::new("packages/web"),
    )
    .unwrap();
    assert_eq!(
        activated
            .root_dependencies
            .iter()
            .map(|root| root.project_root.as_str().to_owned())
            .collect::<Vec<_>>(),
        ["packages/b", "packages/c"]
    );

    let composed = compose_project(
        &two(frontend, native),
        &OmniPath::new("packages/web"),
        vec![explicit(
            r#"{"name":"web","dependencies":{"replace":["common"]}}"#,
        )],
    )
    .unwrap();
    let record = composed
        .overrides
        .iter()
        .find(|record| record.field == FieldPath::Dependencies)
        .expect("project dependency record");
    assert_eq!(record.winner.as_str(), "native");
    assert!(record.masked_by_explicit);
    let finalized = composed.layer.finalize_composed().unwrap();
    assert_eq!(finalized.config.dependencies.to_vec_inner(), ["common"]);
}

#[test]
fn c14_roots_resolve_after_composition_and_missing_roots_fail_with_provenance()
{
    let roots = compose_activations(
        &two(
            json!({"name":"web","dependencies":[{"project_root":"packages/shared"}]}),
            json!({"name":"web","dependencies":[{"project_root":"packages/unused"}]}),
        ),
        &OmniPath::new("packages/web"),
    )
    .unwrap()
    .root_dependencies;
    let catalog =
        BTreeMap::from([("packages/shared".to_string(), "common".to_string())]);
    let error = resolve_root_dependencies(&roots, &catalog).unwrap_err();
    assert!(matches!(
        error,
        CompositionError::UnresolvedRoot { ref root, ref origin }
            if root == "packages/unused" && origin.contains("plugin")
    ));
    let only_shared = compose_activations(
        &two(
            json!({"name":"web"}),
            json!({"name":"web","dependencies":[{"project_root":"packages/shared"}]}),
        ),
        &OmniPath::new("packages/web"),
    )
    .unwrap()
    .root_dependencies;
    assert_eq!(
        resolve_root_dependencies(&only_shared, &catalog).unwrap(),
        ["common"]
    );
}

#[test]
fn c15_plugin_root_references_lower_to_the_activation_scoped_task() {
    let composed = compose_project(
        &composed(vec![activation(
            "frontend",
            "@omni/javascript",
            json!({
                "name":"web",
                "tasks":{
                    "test":{
                        "exec":{"kind":"shell","shell":"test"},
                        "dependencies":[{"kind":"project_root","project_root":"packages/shared","task":"build::debug"}]
                    }
                }
            }),
        )]),
        &OmniPath::new("packages/web"),
        Vec::new(),
    )
    .unwrap();
    let finalized = composed.layer.finalize_composed().unwrap();
    let task = finalized.config.tasks.as_map()["frontend::test"].clone();
    let lowered = task
        .into_task(|_field, root, referenced, _origin| {
            assert_eq!(root.path().as_str(), "packages/shared");
            assert_eq!(referenced, r"frontend::build\:\:debug");
            Ok::<_, ()>("common".to_string())
        })
        .unwrap();
    assert_eq!(
        lowered.dependencies,
        vec![omni_core::TaskDependency::ExplicitProject {
            project: "common".into(),
            task: r"frontend::build\:\:debug".into(),
        }]
    );
}

#[test]
fn override_records_name_every_whole_value_field_kind() {
    let frontend = json!({
        "name": "web",
        "description": "frontend",
        "env": {"vars": {"MODE": "frontend"}},
        "dependencies": [{"project_root": "packages/a"}],
        "cache": {"key": {"env": ["A"]}, "output": {"logs": false}},
        "tasks": {"build": {
            "exec": {"kind": "shell", "shell": "frontend"},
            "dependencies": [{"kind": "own", "task": "prepare"}],
            "with": [{"kind": "upstream", "task": "watch"}]
        }}
    });
    let native = json!({
        "name": "web",
        "description": "native",
        "env": {"vars": {"MODE": "native"}},
        "dependencies": [{"project_root": "packages/b"}],
        "cache": {"key": {"env": ["B"]}, "output": {"logs": true}},
        "tasks": {"build": {
            "exec": {"kind": "shell", "shell": "native"},
            "dependencies": [{"kind": "own", "task": "prepare"}],
            "with": [{"kind": "upstream", "task": "watch"}]
        }}
    });
    let composed = two(frontend, native);
    let deselected =
        compose_project(&composed, &OmniPath::new("packages/web"), Vec::new())
            .unwrap();
    for field in [
        FieldPath::Description,
        FieldPath::Env,
        FieldPath::Dependencies,
        FieldPath::CacheKey,
        FieldPath::CacheOutput,
    ] {
        let record = deselected
            .overrides
            .iter()
            .find(|record| record.field == field)
            .unwrap_or_else(|| panic!("missing {field:?}"));
        assert_eq!(record.winner.as_str(), "native", "{field:?}");
        assert_eq!(record.overridden.len(), 1, "{field:?}");
    }
    // Name coalesces because both activations use `web`.
    assert!(
        !deselected
            .overrides
            .iter()
            .any(|record| record.field == FieldPath::Name)
    );
}

#[test]
fn activation_defaults_and_plugin_values_are_resolved_in_the_tier_order() {
    let composed = two(
        json!({"name":"web","tasks":{"build":{
            "exec":{"kind":"shell","shell":"frontend"},
            "cache":{"enabled":true}
        }}}),
        json!({"name":"web","tasks":{"build":{
            "exec":{"kind":"shell","shell":"native"},
            "cache":{"enabled":false}
        }}}),
    );
    let p = compose_project(
        &composed,
        &OmniPath::new("packages/web"),
        vec![explicit(
            r#"{"name":"web","tasks":{"build":{"alias":"frontend::build"}}}"#,
        )],
    )
    .unwrap()
    .layer
    .finalize_composed()
    .unwrap();
    assert_eq!(
        p.task_cache_enabled["frontend::build"].source,
        CacheEnabledSource::Plugin
    );
    assert!(p.task_cache_enabled["frontend::build"].value);
    assert!(!p.task_cache_enabled["native::build"].value);
}

#[test]
fn inference_allowlists_narrow_without_reordering() {
    let contributions = vec![
        activation("frontend", "@omni/javascript", json!({})),
        activation("native", "@omni/rust", json!({})),
    ];
    let narrowed = omni_plugin_host::filter_activations(
        contributions,
        Some(&["native".to_string()]),
    );
    assert_eq!(narrowed.len(), 1);
    assert_eq!(narrowed[0].activation, "native");
}

#[test]
fn no_explicit_layer_still_uses_the_plugin_name() {
    let p = project(json!({"name":"web"}), Vec::new());
    assert_eq!(p.layer.finalize_composed().unwrap().config.name, "web");
}

#[test]
fn composition_does_not_depend_on_the_root_directory_spelling() {
    let contribution = json!({"name":"web","tasks":{"build":{"exec":{"kind":"shell","shell":"echo"}}}});
    let a = compose_project(
        &composed(vec![activation(
            "frontend",
            "@omni/javascript",
            contribution.clone(),
        )]),
        &OmniPath::new("packages/web"),
        Vec::new(),
    )
    .unwrap();
    let b = compose_project(
        &composed(vec![activation(
            "frontend",
            "@omni/javascript",
            contribution,
        )]),
        &OmniPath::new(Path::new("packages/web")),
        Vec::new(),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(a.layer.layer()).unwrap(),
        serde_json::to_value(b.layer.layer()).unwrap()
    );
}

#[test]
fn task_dependency_variants_use_structured_scoping() {
    let _ = TaskDependencyConfiguration::ScopedOwn {
        plugin: "frontend".into(),
        task: "build".into(),
    };
}

#[test]
fn c22_an_applied_project_cache_value_is_shared_but_a_task_patch_is_activation_local()
 {
    let frontend = json!({"name":"web","tasks":{"build":{
        "exec":{"kind":"shell","shell":"frontend"}
    }}});
    let native = json!({"name":"web","tasks":{"build":{
        "exec":{"kind":"shell","shell":"native"},
        "cache":{"enabled":false}
    }}});
    let composed = two(frontend.clone(), native.clone());

    let shared = compose_project(
        &composed,
        &OmniPath::new("packages/web"),
        vec![
            explicit(r#"{"name":"web","tasks":{"build":{"alias":"frontend::build"}}}"#),
            explicit(r#"{"cache":{"enabled":true}}"#),
        ],
    )
    .unwrap()
    .layer
    .finalize_composed()
    .unwrap();
    assert_eq!(
        shared.task_cache_enabled["frontend::build"].source,
        CacheEnabledSource::ProjectExplicit
    );
    assert_eq!(
        shared.task_cache_enabled["native::build"].source,
        CacheEnabledSource::ProjectExplicit
    );
    assert!(shared.task_cache_enabled["native::build"].value);

    let local = compose_project(
        &composed,
        &OmniPath::new("packages/web"),
        vec![
            explicit(r#"{"name":"web","tasks":{"build":{"alias":"frontend::build"}}}"#),
            explicit(r#"{"tasks":{"frontend::build":{"cache":{"enabled":true}}}}"#),
        ],
    )
    .unwrap()
    .layer
    .finalize_composed()
    .unwrap();
    assert!(local.task_cache_enabled["frontend::build"].value);
    assert!(!local.task_cache_enabled["native::build"].value);
}

#[test]
fn an_inferred_task_without_an_opinion_uses_the_uncached_host_fallback() {
    let p = compose_project(
        &composed(vec![activation(
            "frontend",
            "@omni/javascript",
            json!({"name":"web","tasks":{"build":{"exec":{"kind":"shell","shell":"echo"}}}}),
        )]),
        &OmniPath::new("packages/web"),
        Vec::new(),
    )
    .unwrap()
    .layer
    .finalize_composed()
    .unwrap();
    assert_eq!(
        p.task_cache_enabled["frontend::build"],
        omni_configurations::CacheEnabled {
            value: false,
            source: CacheEnabledSource::HostFallback,
        }
    );
}

#[test]
fn roots_compose_before_explicit_dependency_operations() {
    let empty = compose_project(
        &two(
            json!({"name":"web","dependencies":[{"project_root":"packages/a"}]}),
            json!({"name":"web"}),
        ),
        &OmniPath::new("packages/web"),
        Vec::new(),
    )
    .unwrap()
    .layer
    .finalize_composed()
    .unwrap();
    assert_eq!(
        empty.config.dependencies.to_vec_inner(),
        ["@root/packages/a"]
    );

    let appended = compose_project(
        &two(
            json!({"name":"web","dependencies":[{"project_root":"packages/a"}]}),
            json!({"name":"web"}),
        ),
        &OmniPath::new("packages/web"),
        vec![explicit(r#"{"dependencies":{"append":["b"]}}"#)],
    )
    .unwrap()
    .layer
    .finalize_composed()
    .unwrap();
    assert_eq!(
        appended.config.dependencies.to_vec_inner(),
        ["@root/packages/a", "b"]
    );

    let replaced = compose_project(
        &two(
            json!({"name":"web","dependencies":[{"project_root":"packages/a"}]}),
            json!({"name":"web"}),
        ),
        &OmniPath::new("packages/web"),
        vec![explicit(r#"{"dependencies":{"replace":[]}}"#)],
    )
    .unwrap()
    .layer
    .finalize_composed()
    .unwrap();
    assert!(replaced.config.dependencies.to_vec_inner().is_empty());
}

#[test]
fn a_later_empty_dependency_list_is_a_present_override() {
    let composed = two(
        json!({"name":"web","dependencies":[{"project_root":"packages/a"}]}),
        json!({"name":"web","dependencies":[]}),
    );
    let result =
        compose_project(&composed, &OmniPath::new("packages/web"), Vec::new())
            .unwrap();
    let record = result
        .overrides
        .iter()
        .find(|record| record.field == FieldPath::Dependencies)
        .expect("dependency record");
    assert_eq!(record.winner.as_str(), "native");
    assert!(
        result
            .layer
            .finalize_composed()
            .unwrap()
            .config
            .dependencies
            .to_vec_inner()
            .is_empty()
    );
}

#[test]
fn missing_root_errors_name_the_supplying_activation() {
    let activated = compose_activations(
        &two(
            json!({"name":"web","dependencies":[{"project_root":"packages/unused"}]}),
            json!({"name":"web"}),
        ),
        &OmniPath::new("packages/web"),
    )
    .unwrap();
    let error = omni_plugin_host::resolve_root_dependencies_with_origins(
        &activated.root_dependencies,
        &activated.root_dependency_origins,
        &BTreeMap::new(),
    )
    .unwrap_err();
    assert!(matches!(
        error,
        CompositionError::UnresolvedRoot { ref origin, .. }
            if origin == "frontend"
    ));
}

#[test]
fn defaults_are_composed_at_their_activation_position() {
    let defaults = omni_plugin_host::parse_defaults(&json!({
        "tasks": {"cache": {
            "enabled": true,
            "key": {"files": {"append": ["@workspace/pnpm-lock.yaml"]}}
        }}
    }))
    .unwrap();
    let mut composed = two(
        json!({"name":"web","tasks":{"build":{"exec":{"kind":"shell","shell":"a"}}}}),
        json!({"name":"web","tasks":{"build":{"exec":{"kind":"shell","shell":"b"}}}}),
    );
    composed.defaults.insert("frontend".into(), defaults);
    let p = compose_project(
        &composed,
        &OmniPath::new("packages/web"),
        vec![explicit(
            r#"{"name":"web","tasks":{"build":{"alias":"frontend::build"}}}"#,
        )],
    )
    .unwrap()
    .layer
    .finalize_composed()
    .unwrap();
    assert_eq!(
        p.task_cache_enabled["frontend::build"].source,
        CacheEnabledSource::ActivationDefaults
    );
    assert!(p.task_cache_enabled["frontend::build"].value);
    assert_eq!(
        p.task_cache["frontend::build"]
            .key
            .files
            .clone()
            .normalize()
            .include[0]
            .to_string(),
        "@workspace/pnpm-lock.yaml"
    );
    assert_eq!(
        p.task_cache_enabled["native::build"].source,
        CacheEnabledSource::HostFallback
    );
    assert!(!p.task_cache_enabled["native::build"].value);
}

#[test]
fn plugin_task_enablement_is_inherited_through_explicit_extends() {
    let p = compose_project(
        &composed(vec![activation(
            "frontend",
            "@omni/javascript",
            json!({"name":"web","tasks":{"build":{
                "exec":{"kind":"shell","shell":"a"},
                "cache":{"enabled":false}
            }}}),
        )]),
        &OmniPath::new("packages/web"),
        vec![explicit(
            r#"{"name":"web","tasks":{"release":{"extends":"frontend::build"}}}"#,
        )],
    )
    .unwrap()
    .layer
    .finalize_composed()
    .unwrap();
    assert_eq!(
        p.task_cache_enabled["release"].source,
        CacheEnabledSource::Plugin
    );
    assert!(!p.task_cache_enabled["release"].value);
    assert_eq!(
        p.task_cache_enabled_origin["release"]
            .source
            .contributor_id()
            .unwrap()
            .as_str(),
        "frontend"
    );
}

#[test]
fn cache_enabled_provenance_names_the_real_activation() {
    let p = compose_project(
        &two(
            json!({"name":"web","tasks":{"build":{
                "exec":{"kind":"shell","shell":"a"},
                "cache":{"enabled":false}
            }}}),
            json!({"name":"web","tasks":{"build":{
                "exec":{"kind":"shell","shell":"b"},
                "cache":{"enabled":true}
            }}}),
        ),
        &OmniPath::new("packages/web"),
        vec![explicit(
            r#"{"name":"web","tasks":{"build":{"alias":"frontend::build"}}}"#,
        )],
    )
    .unwrap()
    .layer
    .finalize_composed()
    .unwrap();
    assert_eq!(
        p.task_cache_enabled_origin["frontend::build"]
            .source
            .contributor_id()
            .unwrap()
            .as_str(),
        "frontend"
    );
    assert_eq!(
        p.task_cache_enabled_origin["native::build"]
            .source
            .contributor_id()
            .unwrap()
            .as_str(),
        "native"
    );
}

#[test]
fn a_stale_inference_allowlist_id_fails_clearly() {
    let error = omni_plugin_host::validate_allowlist(
        &["missing".to_string()],
        &BTreeSet::from(["frontend".to_string()]),
    )
    .unwrap_err();
    assert!(matches!(
        error,
        CompositionError::UnknownAllowlistActivation { ref id }
            if id == "missing"
    ));
}

#[test]
fn explicit_replacement_removes_surviving_roots_before_resolution() {
    let origins = BTreeMap::from([(
        "packages/unused".to_string(),
        "frontend".to_string(),
    )]);
    let composed = compose_project(
        &composed(vec![activation(
            "frontend",
            "@omni/javascript",
            json!({"name":"web","dependencies":[{"project_root":"packages/unused"}]}),
        )]),
        &OmniPath::new("packages/web"),
        vec![explicit(r#"{"dependencies":{"replace":[]}}"#)],
    )
    .unwrap();
    let (roots, origins) =
        omni_plugin_host::surviving_roots_from_composed(&composed, &origins);
    assert!(roots.is_empty());
    assert!(
        omni_plugin_host::resolve_root_dependencies_with_origins(
            &roots,
            &origins,
            &BTreeMap::new(),
        )
        .unwrap()
        .is_empty()
    );
}

#[test]
fn a_later_canonical_cache_clear_withdraws_an_earlier_applied_project_value() {
    let applied = BTreeMap::from([(
        "frontend".to_string(),
        vec![LoadedLayer::from_file(
            OmniPath::new("packages/web/apply.yaml"),
            OmniPath::new("packages/web"),
            serde_json::from_str(r#"{"cache":{"enabled":true}}"#).unwrap(),
        )],
    )]);
    for clear in [
        json!({"name":"web","cache":null}),
        json!({"name":"web","cache":{"enabled":null}}),
    ] {
        let composed = two(
            json!({"name":"web","tasks":{"build":{
                "exec":{"kind":"shell","shell":"frontend"}
            }}}),
            clear,
        )
        .with_applied(applied.clone());
        let finalized = compose_project(
            &composed,
            &OmniPath::new("packages/web"),
            Vec::new(),
        )
        .unwrap()
        .layer
        .finalize_composed()
        .unwrap();
        let task = "frontend::build";
        assert_eq!(
            finalized.task_cache_enabled[task].source,
            CacheEnabledSource::HostFallback,
            "the later clear must withdraw the applied project opinion for {task}"
        );
        assert!(!finalized.task_cache_enabled[task].value);
    }
}
