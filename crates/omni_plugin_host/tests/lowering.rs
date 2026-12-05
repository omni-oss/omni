//! P04.2: canonical plugin contributions lower to resolved host layers, and
//! `compose_ordered` accepts the resolved form while rejecting raw plugin
//! operator envelopes.

use std::path::Path;

use config_utils::Presence;
use omni_configurations::{
    ComposeError, Contribution, ContributorId, FieldPath, LoadedLayer,
    compose_ordered,
};
use omni_plugin_host::{
    ActivationContribution, LoweringError, lower_activation, qualify_task,
};
use omni_types::OmniPath;
use serde_json::Value;

const FULL_PROJECT: &str = r#"{
  "name": "frontend",
  "description": "web app",
  "meta": {"owner": {"team": "web"}},
  "env": {"vars": {"NODE_ENV": "production", "LITERAL": "${HOME}"}},
  "cache": {
    "enabled": true,
    "key": {
      "defaults": false,
      "files": {"include": ["@project/src/**"], "exclude": ["@project/src/generated/**"]},
      "env": ["CI"]
    },
    "output": {
      "files": {"include": ["@project/dist/**"]},
      "logs": false
    }
  },
  "dependencies": [{"project_root": "packages/core"}],
  "output_logs": {"new": "all", "cached": "never"},
  "tasks": {
    "base": {
      "base": true,
      "exec": {"kind": "shell", "shell": "pnpm run base"}
    },
    "build": {
      "exec": {"kind": "shell", "shell": "pnpm run build"},
      "args": {"profile": "release"},
      "dependencies": [{"kind": "own", "task": "prepare"}],
      "with": [{"kind": "upstream", "task": "compile"}],
      "description": "build it",
      "enabled": "{{ env.CI }}",
      "interactive": false,
      "persistent": false,
      "extends": ["base"],
      "env": {"vars": {"A": "1"}},
      "cache": {"enabled": false, "key": {"env": ["TASK"]}},
      "meta": {"origin": "plugin"},
      "output_logs": {"new": "failed"},
      "retry": {"max_retries": 2, "strategy": "linear", "base": "500ms"}
    }
  }
}"#;

fn activation(json: Value) -> ActivationContribution {
    ActivationContribution {
        activation: "frontend".into(),
        canonical_name: "@omni/javascript".into(),
        contribution: serde_json::from_value(json).unwrap(),
    }
}

fn full() -> ActivationContribution {
    activation(serde_json::from_str(FULL_PROJECT).unwrap())
}

fn explicit(path: &str, json: &str) -> LoadedLayer {
    LoadedLayer::from_file(
        OmniPath::new(path),
        OmniPath::new(Path::new(path).parent().unwrap()),
        serde_json::from_str(json).unwrap(),
    )
}

#[test]
fn plain_lists_and_maps_lower_to_resolved_value_forms() {
    let lowered = lower_activation(&full(), &OmniPath::new("packages/web"))
        .expect("lower");

    let cache = lowered.layer.cache.as_value().expect("cache");
    assert!(
        cache.enabled.is_absent(),
        "enabled travels beside the layer"
    );
    let key = cache.key.as_value().expect("cache key");
    assert!(key.env.as_value().unwrap().is_value());
    assert_eq!(
        key.env
            .as_value()
            .unwrap()
            .as_vec()
            .iter()
            .map(|item| item.as_ref().clone())
            .collect::<Vec<_>>(),
        ["CI"]
    );
    let files = key.files.as_value().expect("files");
    let omni_glob_config::MergeGlobLayer::IncludeAndExclude {
        include,
        exclude,
    } = files
    else {
        panic!("resolved include/exclude form");
    };
    let include = include.as_value().unwrap();
    assert!(matches!(
        include,
        omni_config_types::MergeSingleOrMany::List(list) if list.is_value()
    ));
    assert!(exclude.is_value());

    let env = lowered.layer.env.as_value().expect("env").vars.as_value();
    let vars = env.unwrap();
    assert!(vars.is_value());
    assert_eq!(
        vars.as_map().get("LITERAL").map(|v| v.as_ref().as_str()),
        Some("${HOME}")
    );

    let output_logs = lowered.layer.output_logs.as_value().unwrap();
    assert!(matches!(
        output_logs,
        Some(omni_configurations::OutputLogsLayer::Split(_))
    ));
    assert_eq!(
        lowered.project_root_dependencies,
        Presence::Value(Some(vec![omni_plugin::RootRef {
            project_root: omni_plugin::WorkspacePath::parse("packages/core")
                .unwrap()
        }]))
    );
}

#[test]
fn tasks_are_qualified_and_cache_enablement_travels_beside_them() {
    let lowered = lower_activation(&full(), &OmniPath::new("packages/web"))
        .expect("lower");

    let tasks = lowered.layer.tasks.as_value().expect("tasks");
    let build = tasks
        .as_map()
        .get(&omni_configurations::scoped_task_key("frontend", "build"))
        .expect("qualified key");
    let omni_configurations::TaskLayer::Normal(declarations) = build else {
        panic!("normal task");
    };
    let task = declarations.first_task().expect("one declaration");
    assert!(!task.base);
    assert_eq!(
        task.exec.as_value().unwrap().as_ref().unwrap(),
        &omni_command_config::CommandConfig::Shell("pnpm run build".into())
    );
    assert_eq!(
        task.cache.as_value().unwrap().enabled,
        Presence::Value(Some(false))
    );
    let deps = task.dependencies.as_value().expect("dependencies");
    assert!(deps.is_value());
    assert!(matches!(
        deps.as_vec()[0],
        omni_configurations::TaskDependencyConfiguration::ScopedOwn { .. }
    ));
    assert!(matches!(
        task.extends.as_value().unwrap(),
        omni_config_types::SingleOrMany::Many(items) if items == &vec!["frontend::base".to_string()]
    ));
    assert!(task.retry.as_value().unwrap().is_some());

    let project = lowered
        .enabled
        .iter()
        .find(|d| matches!(d.scope, omni_configurations::EnabledScope::Project))
        .expect("project enablement");
    assert!(project.value);
    let task_decl = lowered
        .enabled
        .iter()
        .find(|d| matches!(d.scope, omni_configurations::EnabledScope::Task(_)))
        .expect("task enablement");
    assert_eq!(
        task_decl.scope,
        omni_configurations::EnabledScope::Task(
            omni_configurations::scoped_task_key("frontend", "build")
        )
    );
    assert!(!task_decl.value);
    assert_eq!(
        task_decl.origin.source.contributor_id().unwrap().as_str(),
        "frontend"
    );
}

#[test]
fn the_lowered_layer_composes_but_raw_operator_envelopes_are_rejected() {
    let lowered = lower_activation(&full(), &OmniPath::new("packages/web"))
        .expect("lower");
    let contribution = Contribution {
        id: ContributorId::new("frontend"),
        layer: lowered.layer,
        base_dir: OmniPath::new("packages/web"),
        enabled: lowered.enabled,
    };
    let composed = compose_ordered(
        OmniPath::new("packages/web"),
        &[ContributorId::new("frontend")],
        vec![contribution],
        vec![explicit("packages/web/project.yaml", r#"{"name":"web"}"#)],
    )
    .expect("the resolved form composes");
    let finalized = composed.layer.finalize_composed().unwrap();
    assert_eq!(finalized.config.name, "web");
    assert!(
        finalized
            .config
            .tasks
            .as_map()
            .contains_key("frontend::build")
    );

    for raw in [
        r#"{"dependencies":{"append":["x"]}}"#,
        r#"{"dependencies":{"replace":[]}}"#,
        r#"{"cache":{"key":{"env":{"append":["A"]}}}}"#,
        r#"{"cache":{"key":{"files":{"include":{"append":["@project/src/**"]}}}}}"#,
        r#"{"tasks":{"a":{"alias":"build"}}}"#,
    ] {
        let raw_layer: omni_configurations::ProjectLayer =
            serde_json::from_str(raw).unwrap();
        let error = compose_ordered(
            OmniPath::new("packages/web"),
            &[ContributorId::new("frontend")],
            vec![Contribution {
                id: ContributorId::new("frontend"),
                layer: raw_layer,
                base_dir: OmniPath::new("packages/web"),
                enabled: Vec::new(),
            }],
            vec![explicit("packages/web/project.yaml", r#"{"name":"web"}"#)],
        )
        .unwrap_err();
        assert!(
            matches!(error, ComposeError::ForbiddenForm { .. }),
            "{raw}: {error:?}"
        );
    }
}

#[test]
fn qualification_escapes_raw_delimiters() {
    let key = qualify_task("frontend", "build").unwrap();
    assert_eq!(
        omni_configurations::display_task_key(&key),
        "frontend::build"
    );
    let key = qualify_task("frontend", "build::debug").unwrap();
    assert_eq!(
        omni_configurations::display_task_key(&key),
        r"frontend::build\:\:debug"
    );
    let key = qualify_task("frontend", "a#b").unwrap();
    assert_eq!(
        omni_configurations::display_task_key(&key),
        r"frontend::a\#b"
    );
}

#[test]
fn field_paths_are_available_for_override_records() {
    // Keep the public field-path surface checked: P04.5's override log records
    // these kinds, and the names must not drift.
    let fields = [
        FieldPath::Name,
        FieldPath::Dependencies,
        FieldPath::Env,
        FieldPath::CacheKey,
        FieldPath::CacheOutput,
        FieldPath::TaskDependencies("frontend::build".into()),
        FieldPath::TaskWith("frontend::build".into()),
    ];
    assert_eq!(fields.len(), 7);
}

#[test]
fn canonical_clears_lower_to_absence_before_the_guard_sees_them() {
    let cleared = activation(
        serde_json::from_str(
            r#"{
          "description": null,
          "env": null,
          "output_logs": null,
          "cache": null,
          "tasks": {"build": {
            "exec": null,
            "description": null,
            "retry": null,
            "extends": null,
            "output_logs": null,
            "cache": null
          }}
        }"#,
        )
        .unwrap(),
    );
    let lowered =
        lower_activation(&cleared, &OmniPath::new("packages/web")).unwrap();
    assert!(lowered.layer.description.is_absent());
    assert!(lowered.layer.env.is_absent());
    assert!(lowered.layer.output_logs.is_absent());
    assert!(lowered.layer.cache.is_absent());
    let task = lowered
        .layer
        .tasks
        .as_value()
        .unwrap()
        .as_map()
        .get(&omni_configurations::scoped_task_key("frontend", "build"))
        .unwrap();
    let omni_configurations::TaskLayer::Normal(declarations) = task else {
        panic!("normal task");
    };
    let task = declarations.first_task().unwrap();
    assert!(task.exec.is_absent());
    assert!(task.description.is_absent());
    assert!(task.retry.is_absent());
    assert!(task.extends.is_absent());
    assert!(task.output_logs.is_absent());
    assert!(task.cache.is_absent());
    assert!(
        compose_ordered(
            OmniPath::new("packages/web"),
            &[ContributorId::new("frontend")],
            vec![Contribution {
                id: ContributorId::new("frontend"),
                layer: lowered.layer,
                base_dir: OmniPath::new("packages/web"),
                enabled: lowered.enabled,
            }],
            vec![explicit("packages/web/project.yaml", r#"{"name":"web"}"#,)],
        )
        .is_ok()
    );
}

#[test]
fn nested_null_args_and_meta_are_rejected_not_stringified() {
    for json in [
        serde_json::json!({"tasks":{"build":{"args":{"x":null}}}}),
        serde_json::json!({"meta":{"x":null}}),
    ] {
        let contribution = activation(json);
        let error =
            lower_activation(&contribution, &OmniPath::new("p")).unwrap_err();
        assert!(
            matches!(error, LoweringError::NullValue { .. }),
            "{error:?}"
        );
    }
}
