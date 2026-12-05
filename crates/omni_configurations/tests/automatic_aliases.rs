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
        p.aliases.resolve(r"check\#fast"),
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
    assert_eq!(occupied.aliases.resolve(r"check\#fast"), None);
    assert!(occupied.config.tasks.as_map().contains_key(r"check\#fast"));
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
fn a_literal_qualified_looking_task_is_always_escaped() {
    let p = compose(
        &[],
        vec![],
        vec![explicit(
            r#"{"name":"web","tasks":{"frontend\\:\\:build":{"exec":"literal"}}}"#,
        )],
    )
    .unwrap();
    assert!(
        p.config.tasks.as_map().contains_key(r"frontend\:\:build"),
        "the literal public key is always escaped"
    );
    assert!(!p.config.tasks.as_map().contains_key("frontend::build"));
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
    assert_eq!(p.aliases.resolve(r"frontend\:\:build"), Some("real"));
    assert_eq!(p.aliases.resolve("frontend::build"), None);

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

fn lowered_dependencies(
    task: omni_configurations::TaskConfiguration,
) -> Vec<omni_core::TaskDependency> {
    task.into_task(|_, _, _, _| -> Result<String, ()> {
        unreachable!("literal references need no root resolution")
    })
    .unwrap()
    .dependencies
}

fn dependency_task(reference: &omni_core::TaskDependency) -> &str {
    match reference {
        omni_core::TaskDependency::Own { task }
        | omni_core::TaskDependency::ExplicitProject { task, .. }
        | omni_core::TaskDependency::Upstream { task } => task,
    }
}

#[test]
fn literal_references_lower_to_escaped_keys() {
    for json in [
        r#"{"dependencies":[{"task":"frontend::build"}]}"#,
        r#"{"dependencies":[{"project":"lib","task":"frontend::build"}]}"#,
        r#"{"dependencies":["^frontend\\:\\:build"]}"#,
    ] {
        let task: omni_configurations::TaskConfiguration =
            serde_json::from_str(json).unwrap();
        let dependencies = lowered_dependencies(task);
        assert_eq!(
            dependency_task(&dependencies[0]),
            r"frontend\:\:build",
            "{json}"
        );
    }
}

#[test]
fn literal_with_references_lower_to_escaped_keys() {
    let task: omni_configurations::TaskConfiguration =
        serde_json::from_str(r#"{"with":[{"task":"frontend::build"}]}"#)
            .unwrap();
    let lowered = task
        .into_task(|_, _, _, _| -> Result<String, ()> { unreachable!() })
        .unwrap();
    assert_eq!(dependency_task(&lowered.siblings[0]), r"frontend\:\:build");
}

#[test]
fn a_literal_reference_uses_the_canonical_alias_key() {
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
    let alias_key = r"frontend\:\:build";
    assert_eq!(p.aliases.resolve(alias_key), Some("real"));
    let mut task: omni_configurations::TaskConfiguration =
        serde_json::from_str(
            r#"{"dependencies":[{"task":"frontend::build"}]}"#,
        )
        .unwrap();
    let dependencies = lowered_dependencies(std::mem::take(&mut task));
    assert_eq!(dependency_task(&dependencies[0]), alias_key);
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
fn literal_public_keys_are_independent_of_declaration_order() {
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
        assert_eq!(key_for("scoped"), "frontend::build");
        assert_eq!(key_for("colon"), r"frontend\:\:build");
        assert_eq!(key_for("backslash"), r"frontend\\:\\:build");
    }
}

#[test]
fn tasks_and_aliases_use_their_own_escaped_public_keys() {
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
    let alias_key = r"frontend\:\:build";
    let task_key = r"frontend\\:\\:build";
    assert!(p.config.tasks.as_map().contains_key(task_key));
    assert_eq!(p.aliases.resolve(alias_key), Some("real"));
    assert_eq!(p.aliases.resolve(task_key), None);

    let alias_reference: omni_configurations::TaskConfiguration =
        serde_json::from_str(
            r#"{"dependencies":[{"task":"frontend::build"}]}"#,
        )
        .unwrap();
    let alias_dependencies = lowered_dependencies(alias_reference);
    assert_eq!(dependency_task(&alias_dependencies[0]), alias_key);

    let task_reference: omni_configurations::TaskConfiguration =
        serde_json::from_str(
            r#"{"dependencies":[{"task":"frontend\\:\\:build"}]}"#,
        )
        .unwrap();
    let task_dependencies = lowered_dependencies(task_reference);
    assert_eq!(dependency_task(&task_dependencies[0]), task_key);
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

#[test]
fn an_ambiguous_automatic_alias_uses_public_escaped_spellings() {
    let error = compose(
        &["a", "b"],
        vec![
            contribution("a", r#"{"a::build\\#x":{"exec":"x"}}"#),
            contribution("b", r#"{"b::build\\#x":{"exec":"x"}}"#),
        ],
        vec![explicit(r#"{"name":"web"}"#)],
    )
    .unwrap_err();
    let FinalizeError::TaskAlias(error) = error else {
        panic!("expected an alias error");
    };
    assert_eq!(
        error.kind(),
        omni_configurations::TaskAliasErrorKind::AmbiguousAutomaticAlias
    );
    let message = error.to_string();
    assert!(!message.contains('\0'), "{message}");
    assert!(message.contains(r"build\#x"), "{message}");
    assert!(message.contains(r"a::build\#x, b::build\#x"), "{message}");
    assert!(!message.contains(r"\\#x"), "{message}");
}
