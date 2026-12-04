//! P04.3 F03 variants: activation-scoped tasks and host-owned automatic
//! aliases.

use std::path::Path;

use omni_configurations::{
    Contribution, ContributorId, FinalizeError, FinalizedProject, LoadedLayer,
    ProjectLayer, TaskAliasErrorKind, compose_ordered,
};
use omni_types::OmniPath;

fn contribution(name: &str, tasks: &str) -> Contribution {
    Contribution {
        id: ContributorId::new(name),
        layer: serde_json::from_str::<ProjectLayer>(&format!(
            r#"{{"tasks":{tasks}}}"#
        ))
        .unwrap(),
        base_dir: OmniPath::new(name),
        enabled: Vec::new(),
    }
}

fn explicit(json: &str) -> LoadedLayer {
    LoadedLayer::from_file(
        OmniPath::new("app/project.yaml"),
        OmniPath::new(Path::new("app")),
        serde_json::from_str::<ProjectLayer>(json).unwrap(),
    )
}

fn compose(
    names: &[&str],
    contributions: Vec<Contribution>,
    explicit: Vec<LoadedLayer>,
) -> Result<FinalizedProject, FinalizeError> {
    let order: Vec<_> =
        names.iter().map(|name| ContributorId::new(*name)).collect();
    let composed =
        compose_ordered(OmniPath::new("app"), &order, contributions, explicit)
            .expect("composition succeeds");
    composed.layer.finalize_composed()
}

#[test]
fn activation_scoped_tasks_stay_distinct_and_one_gets_an_automatic_alias() {
    let p = compose(
        &["frontend"],
        vec![contribution(
            "frontend",
            r#"{"frontend::build":{"exec":"frontend"}}"#,
        )],
        vec![explicit(r#"{"name":"web"}"#)],
    )
    .unwrap();
    assert!(p.config.tasks.as_map().contains_key("frontend::build"));
    assert_eq!(p.aliases.resolve("build"), Some("frontend::build"));
    assert!(!p.config.tasks.as_map().contains_key("build"));
}

#[test]
fn two_activations_with_the_same_local_name_are_an_ambiguous_alias_error() {
    let error = compose(
        &["frontend", "native"],
        vec![
            contribution(
                "frontend",
                r#"{"frontend::build":{"exec":"frontend"}}"#,
            ),
            contribution("native", r#"{"native::build":{"exec":"native"}}"#),
        ],
        vec![explicit(r#"{"name":"web"}"#)],
    )
    .unwrap_err();
    let FinalizeError::TaskAlias(error) = error else {
        panic!("expected an alias error");
    };
    assert_eq!(error.kind(), TaskAliasErrorKind::AmbiguousAutomaticAlias);
    let message = error.to_string();
    assert!(
        message.contains("frontend::build")
            && message.contains("native::build"),
        "{message}"
    );
    assert!(message.contains("'build'"), "{message}");
}

#[test]
fn an_explicit_alias_selects_a_candidate_and_suppresses_ambiguity() {
    let p = compose(
        &["frontend", "native"],
        vec![
            contribution(
                "frontend",
                r#"{"frontend::build":{"exec":"frontend"}}"#,
            ),
            contribution("native", r#"{"native::build":{"exec":"native"}}"#),
        ],
        vec![explicit(
            r#"{"name":"web","tasks":{"build":{"alias":"native::build"}}}"#,
        )],
    )
    .unwrap();
    assert_eq!(p.aliases.resolve("build"), Some("native::build"));
    assert!(p.config.tasks.as_map().contains_key("frontend::build"));
    assert!(p.config.tasks.as_map().contains_key("native::build"));
}

#[test]
fn an_explicit_unqualified_task_occupies_the_name_and_never_inherits_inference()
{
    let p = compose(
        &["frontend"],
        vec![contribution(
            "frontend",
            r#"{"frontend::build":{"exec":"frontend"}}"#,
        )],
        vec![explicit(
            r#"{"name":"web","tasks":{"build":{"description":"aggregate"}}}"#,
        )],
    )
    .unwrap();
    assert!(p.config.tasks.as_map().contains_key("build"));
    assert_eq!(p.aliases.resolve("build"), None);
    assert_eq!(
        p.config.tasks.as_map()["build"].exec,
        None,
        "the unqualified task is its own commandless task"
    );
    assert_eq!(
        p.config.tasks.as_map()["frontend::build"].exec,
        Some(omni_command_config::CommandConfig::Shell("frontend".into()))
    );
}

#[test]
fn a_base_template_never_gets_an_automatic_alias() {
    let p = compose(
        &["frontend"],
        vec![contribution(
            "frontend",
            r#"{"frontend::tpl":{"base":true,"exec":"tpl"},
                "frontend::build":{"exec":"build"}}"#,
        )],
        vec![explicit(r#"{"name":"web"}"#)],
    )
    .unwrap();
    assert_eq!(p.aliases.resolve("tpl"), None);
    assert_eq!(p.aliases.resolve("build"), Some("frontend::build"));
}

#[test]
fn qualified_declaration_keys_aliases_and_extends_parse() {
    let p = compose(
        &["frontend", "native"],
        vec![
            contribution(
                "frontend",
                r#"{"frontend::build":{"exec":"frontend"}}"#,
            ),
            contribution(
                "native",
                r#"{"native::build":{"exec":"native"},
                    "native::release":{"extends":"native::build"}}"#,
            ),
        ],
        vec![explicit(
            r#"{"name":"web",
               "tasks":{
                 "build":{"alias":"frontend::build"},
                 "frontend::build":{"description":"custom"},
                 "compile":{"alias":"frontend::build"}}}"#,
        )],
    )
    .unwrap();
    assert_eq!(p.aliases.resolve("compile"), Some("frontend::build"));
    assert_eq!(
        p.config.tasks.as_map()["frontend::build"]
            .description
            .as_deref(),
        Some("custom")
    );
}

#[test]
fn plugin_qualified_dependencies_and_with_lower_to_scoped_keys() {
    let layer: ProjectLayer = serde_json::from_str(
        r#"{"tasks":{"frontend::test":{
            "exec":"test",
            "dependencies":["frontend::build"],
            "with":[{"plugin":"native","task":"watch"}]
        }}}"#,
    )
    .unwrap();
    let task = layer.tasks.as_value().unwrap().as_map()
        [&omni_configurations::scoped_task_key("frontend", "test")]
        .clone();
    let omni_configurations::TaskLayer::Normal(declarations) = task else {
        panic!("normal task")
    };
    let task = declarations.first_task().unwrap();
    assert!(matches!(
        &task.dependencies.as_value().unwrap().as_vec()[0],
        omni_configurations::TaskDependencyConfiguration::ScopedOwn { plugin, task }
            if plugin == "frontend" && task == "build"
    ));
    assert!(matches!(
        &task.with.as_value().unwrap().as_vec()[0],
        omni_configurations::TaskDependencyConfiguration::ScopedOwn { plugin, task }
            if plugin == "native" && task == "watch"
    ));
}

#[test]
fn escaped_local_names_get_the_same_alias_key_as_authored_declarations() {
    let p = compose(
        &["frontend"],
        vec![contribution(
            "frontend",
            r#"{"frontend::check\\#fast":{"exec":"check"}}"#,
        )],
        vec![explicit(r#"{"name":"web"}"#)],
    )
    .unwrap();
    assert_eq!(
        p.aliases.resolve("check#fast"),
        Some(r"frontend::check\#fast")
    );

    let occupied = compose(
        &["frontend"],
        vec![contribution(
            "frontend",
            r#"{"frontend::check\\#fast":{"exec":"check"}}"#,
        )],
        vec![explicit(
            r#"{"name":"web","tasks":{"check\\#fast":{"exec":"own"}}}"#,
        )],
    )
    .unwrap();
    assert_eq!(occupied.aliases.resolve("check#fast"), None);
    assert!(occupied.config.tasks.as_map().contains_key("check#fast"));
}

#[test]
fn a_literal_qualified_looking_task_coexists_with_the_scoped_task() {
    let p = compose(
        &["frontend"],
        vec![contribution(
            "frontend",
            r#"{"frontend::build":{"exec":"scoped"}}"#,
        )],
        vec![explicit(
            r#"{"name":"web","tasks":{"frontend\\:\\:build":{"exec":"literal"}}}"#,
        )],
    )
    .unwrap();
    assert_eq!(
        p.config.tasks.as_map()["frontend::build"].exec,
        Some(omni_command_config::CommandConfig::Shell("scoped".into()))
    );
    assert_eq!(
        p.config.tasks.as_map()[r"frontend\:\:build"].exec,
        Some(omni_command_config::CommandConfig::Shell("literal".into()))
    );
    assert_eq!(p.aliases.resolve("build"), Some("frontend::build"));
}

#[test]
fn a_literal_qualified_looking_task_alone_keeps_its_raw_name() {
    let p = compose(
        &[],
        vec![],
        vec![explicit(
            r#"{"name":"web","tasks":{"frontend\\:\\:build":{"exec":"literal"}}}"#,
        )],
    )
    .unwrap();
    assert!(
        p.config.tasks.as_map().contains_key("frontend::build"),
        "no scoped task exists, so the literal name keeps its old identity"
    );
    assert!(!p.config.tasks.as_map().contains_key(r"frontend\:\:build"));
}

#[test]
fn a_literal_qualified_looking_local_name_occupies_its_automatic_alias() {
    let p = compose(
        &["a", "x"],
        vec![
            contribution("a", r#"{"a::b":{"exec":"scoped"}}"#),
            contribution("x", r#"{"x::a\\:\\:b":{"exec":"literal"}}"#),
        ],
        vec![explicit(r#"{"name":"web"}"#)],
    )
    .unwrap();
    assert_eq!(p.aliases.resolve("a::b"), None);
    assert_eq!(p.aliases.resolve("b"), Some("a::b"));
    assert!(p.config.tasks.as_map().contains_key("a::b"));
    assert!(p.config.tasks.as_map().contains_key(r"x::a\:\:b"));
}

#[test]
fn an_authored_literal_alias_key_is_publicly_spelled() {
    let p = compose(
        &[],
        vec![],
        vec![explicit(
            r#"{"name":"web","tasks":{
                "real":{"exec":"x"},
                "frontend\\:\\:build":{"alias":"real"}
            }}"#,
        )],
    )
    .unwrap();
    assert_eq!(p.aliases.resolve("frontend::build"), Some("real"));
    assert_eq!(p.aliases.resolve(r"frontend\:\:build"), None);

    let p = compose(
        &["frontend"],
        vec![contribution(
            "frontend",
            r#"{"frontend::build":{"exec":"scoped"}}"#,
        )],
        vec![explicit(
            r#"{"name":"web","tasks":{
                "real":{"exec":"x"},
                "frontend\\:\\:build":{"alias":"real"}
            }}"#,
        )],
    )
    .unwrap();
    assert_eq!(p.aliases.resolve(r"frontend\:\:build"), Some("real"));
    assert_eq!(p.aliases.resolve("frontend::build"), None);
}

#[test]
fn a_literal_reference_resolves_through_the_alias_index() {
    let p = compose(
        &["frontend"],
        vec![contribution(
            "frontend",
            r#"{"frontend::build":{"exec":"scoped"}}"#,
        )],
        vec![explicit(
            r#"{"name":"web","tasks":{
                "real":{"exec":"x"},
                "frontend\\:\\:build":{"alias":"real"}
            }}"#,
        )],
    )
    .unwrap();
    let mut task: omni_configurations::TaskConfiguration =
        serde_json::from_str(r#"{"dependencies":["frontend\\:\\:build"]}"#)
            .unwrap();
    task.resolve_literal_task_keys(&p, |_| None);
    let deps = task.dependencies.to_vec();
    assert!(matches!(
        &deps[0],
        omni_configurations::TaskDependencyConfiguration::Own { task }
            if task == r"frontend\:\:build"
    ));
}

#[test]
fn a_literal_reference_prefers_the_escaped_literal_task() {
    let p = compose(
        &["frontend"],
        vec![contribution(
            "frontend",
            r#"{"frontend::build":{"exec":"scoped"}}"#,
        )],
        vec![explicit(
            r#"{"name":"web","tasks":{"frontend\\:\\:build":{"exec":"literal"}}}"#,
        )],
    )
    .unwrap();
    let mut task: omni_configurations::TaskConfiguration =
        serde_json::from_str(r#"{"dependencies":["frontend\\:\\:build"]}"#)
            .unwrap();
    task.resolve_literal_task_keys(&p, |_| None);
    assert_eq!(task.dependencies.to_vec()[0].task(), r"frontend\:\:build");
    assert!(matches!(
        &task.dependencies.to_vec()[0],
        omni_configurations::TaskDependencyConfiguration::Own { .. }
    ));
}

#[test]
fn a_literal_reference_alone_keeps_the_raw_identity() {
    let p = compose(
        &[],
        vec![],
        vec![explicit(
            r#"{"name":"web","tasks":{"frontend\\:\\:build":{"exec":"literal"}}}"#,
        )],
    )
    .unwrap();
    let mut task: omni_configurations::TaskConfiguration =
        serde_json::from_str(r#"{"dependencies":["frontend\\:\\:build"]}"#)
            .unwrap();
    task.resolve_literal_task_keys(&p, |_| None);
    assert_eq!(task.dependencies.to_vec()[0].task(), "frontend::build");
}

#[test]
fn a_missing_literal_does_not_bind_to_the_scoped_task() {
    let p = compose(
        &["frontend"],
        vec![contribution(
            "frontend",
            r#"{"frontend::build":{"exec":"scoped"}}"#,
        )],
        vec![explicit(r#"{"name":"web"}"#)],
    )
    .unwrap();
    let mut task: omni_configurations::TaskConfiguration =
        serde_json::from_str(r#"{"dependencies":["frontend\\:\\:build"]}"#)
            .unwrap();
    task.resolve_literal_task_keys(&p, |_| None);
    assert_eq!(
        task.dependencies.to_vec()[0].task(),
        r"frontend\:\:build",
        "the escaped key is absent from the map, so the reference fails as a missing literal"
    );
}

#[test]
fn an_explicit_project_literal_resolves_against_the_target_project() {
    let target = compose(
        &["frontend"],
        vec![contribution(
            "frontend",
            r#"{"frontend::build":{"exec":"scoped"}}"#,
        )],
        vec![explicit(
            r#"{"name":"lib","tasks":{"frontend\\:\\:build":{"exec":"literal"}}}"#,
        )],
    )
    .unwrap();
    assert_eq!(target.config.name, "lib");
    let p = compose(&[], vec![], vec![explicit(r#"{"name":"web"}"#)]).unwrap();
    let mut task: omni_configurations::TaskConfiguration =
        serde_json::from_str(
            r#"{"dependencies":[{"project":"lib","task":"frontend::build"}]}"#,
        )
        .unwrap();
    task.resolve_literal_task_keys(&p, |name| {
        (name == "lib").then_some(&target)
    });
    assert!(matches!(
        &task.dependencies.to_vec()[0],
        omni_configurations::TaskDependencyConfiguration::ExplicitProject {
            project,
            task,
        } if project == "lib" && task == r"frontend\:\:build"
    ));
}

#[test]
fn an_upstream_literal_keeps_the_raw_identity_for_the_graph() {
    let p = compose(&[], vec![], vec![explicit(r#"{"name":"web"}"#)]).unwrap();
    let mut task: omni_configurations::TaskConfiguration =
        serde_json::from_str(r#"{"dependencies":["^frontend\\:\\:build"]}"#)
            .unwrap();
    task.resolve_literal_task_keys(&p, |_| None);
    assert!(matches!(
        &task.dependencies.to_vec()[0],
        omni_configurations::TaskDependencyConfiguration::UpstreamLiteral {
            task,
        } if task == "frontend::build"
    ));
}

fn internal_tasks_layer(tasks: &[(String, &str)]) -> LoadedLayer {
    let mut layer: ProjectLayer =
        serde_json::from_str(r#"{"name":"web"}"#).unwrap();
    let mut map =
        omni_configurations::TaskMap::value_with_profile(Default::default());
    for (key, exec) in tasks {
        let task: omni_configurations::TaskLayer =
            serde_json::from_value(serde_json::json!({"exec": exec})).unwrap();
        map.as_map_mut().insert(key.clone(), task);
    }
    layer.tasks = config_utils::Presence::Value(map);
    LoadedLayer::from_file(
        OmniPath::new("app/project.yaml"),
        OmniPath::new(Path::new("app")),
        layer,
    )
}

#[test]
fn literal_identity_survives_colliding_declaration_orders() {
    let scoped = omni_configurations::scoped_task_key("frontend", "build");
    let colon = omni_configurations::literal_task_key("frontend::build");
    let backslash =
        omni_configurations::literal_task_key("frontend\\:\\:build");
    for literals in [
        [("colon", colon.clone()), ("backslash", backslash.clone())],
        [("backslash", backslash.clone()), ("colon", colon.clone())],
    ] {
        let mut tasks = vec![(scoped.clone(), "scoped")];
        tasks.extend(literals.iter().map(|(name, key)| (key.clone(), *name)));
        let p =
            compose(&[], vec![], vec![internal_tasks_layer(&tasks)]).unwrap();
        let key_for = |exec: &str| {
            p.config
                .tasks
                .as_map()
                .iter()
                .find(|(_, task)| {
                    task.exec
                        == Some(omni_command_config::CommandConfig::Shell(
                            exec.into(),
                        ))
                })
                .map(|(key, _)| key.clone())
                .unwrap_or_else(|| panic!("no task with exec {exec}"))
        };
        let colon_key = key_for("colon");
        let backslash_key = key_for("backslash");
        assert_ne!(colon_key, backslash_key);

        for (dependency, dependency_key, with, with_key) in [
            (
                "frontend::build",
                &colon_key,
                "frontend\\:\\:build",
                &backslash_key,
            ),
            (
                "frontend\\:\\:build",
                &backslash_key,
                "frontend::build",
                &colon_key,
            ),
        ] {
            let mut authored: omni_configurations::TaskConfiguration =
                serde_json::from_value(serde_json::json!({
                    "dependencies": [{"task": dependency}],
                    "with": [{"task": with}],
                }))
                .unwrap();
            authored.resolve_literal_task_keys(&p, |_| None);
            assert_eq!(
                authored.dependencies.to_vec()[0].task(),
                *dependency_key,
                "dependency resolution through authored `{dependency}`"
            );
            assert_eq!(
                authored.with.to_vec()[0].task(),
                *with_key,
                "with resolution through authored `{with}`"
            );
        }
    }
}

#[test]
fn tasks_and_aliases_allocate_one_shared_public_namespace() {
    let p = compose(
        &["frontend"],
        vec![contribution(
            "frontend",
            r#"{"frontend::build":{"exec":"scoped"}}"#,
        )],
        vec![
            explicit(
                r#"{"name":"web","tasks":{
                    "real":{"exec":"x"},
                    "frontend\\:\\:build":{"alias":"real"}
                }}"#,
            ),
            internal_tasks_layer(&[(
                omni_configurations::literal_task_key("frontend\\:\\:build"),
                "raw-task",
            )]),
        ],
    )
    .unwrap();
    let raw_task_key = r"frontend\:\:build".to_string();
    let alias_key = omni_types::TaskReference::from_raw_components(
        false,
        None,
        None,
        raw_task_key.clone(),
    )
    .unwrap()
    .format();
    assert_ne!(alias_key, raw_task_key);
    assert!(p.config.tasks.as_map().contains_key(&raw_task_key));
    assert_eq!(p.aliases.resolve(&alias_key), Some("real"));
    assert_eq!(p.aliases.resolve(&raw_task_key), None);

    let mut alias_reference: omni_configurations::TaskConfiguration =
        omni_configurations::TaskConfiguration {
            dependencies: config_utils::ListConfig::value(vec![
                omni_configurations::TaskDependencyConfiguration::OwnLiteral {
                    task: "frontend::build".into(),
                },
            ]),
            ..Default::default()
        };
    alias_reference.resolve_literal_task_keys(&p, |_| None);
    assert_eq!(
        alias_reference.dependencies.to_vec()[0].task(),
        alias_key,
        "the alias reference uses the allocated alias key"
    );

    let mut task_reference: omni_configurations::TaskConfiguration =
        omni_configurations::TaskConfiguration {
            dependencies: config_utils::ListConfig::value(vec![
                omni_configurations::TaskDependencyConfiguration::OwnLiteral {
                    task: raw_task_key.clone(),
                },
            ]),
            ..Default::default()
        };
    task_reference.resolve_literal_task_keys(&p, |_| None);
    assert_eq!(
        task_reference.dependencies.to_vec()[0].task(),
        raw_task_key,
        "the task reference keeps the raw task key"
    );
}

#[test]
fn a_scoped_display_does_not_occupy_the_literal_alias_name() {
    let p = compose(
        &["a", "x"],
        vec![
            contribution("a", r#"{"a::b":{"exec":"scoped"}}"#),
            contribution("x", r#"{"x::a\\:\\:b":{"exec":"literal-local"}}"#),
        ],
        vec![explicit(r#"{"name":"web"}"#)],
    )
    .unwrap();
    let alias_key = omni_types::TaskReference::from_raw_components(
        false,
        None,
        None,
        "a::b".to_owned(),
    )
    .unwrap()
    .format();
    assert_eq!(
        p.aliases.resolve(&alias_key),
        Some("x::a\\:\\:b"),
        "a scoped task displaying `a::b` does not claim the literal alias"
    );
}
