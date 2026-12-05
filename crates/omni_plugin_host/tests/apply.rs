//! P04.3: workspace-selected application files, extension closure and
//! activation-scoped task patches.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use omni_configurations::{
    Contribution, ContributorId, LoadedLayer, ProjectLayer,
    TaskDependencyConfiguration, TaskLayer,
};
use omni_plugin_host::{ApplySelection, ApplySkipReason, apply_files};
use omni_types::OmniPath;
use system_traits::impls::RealSys;
use tempfile::TempDir;

fn write(root: &Path, rel: &str, contents: &str) -> PathBuf {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, contents).unwrap();
    path
}

fn inferred(tasks: &[&str]) -> BTreeMap<String, BTreeSet<String>> {
    let mut map = BTreeMap::new();
    map.insert(
        "frontend".to_string(),
        tasks
            .iter()
            .map(|task| {
                omni_plugin_host::qualify_task("frontend", task).unwrap()
            })
            .collect(),
    );
    map
}

fn selection(root: &Path, files: &[&str]) -> ApplySelection {
    ApplySelection {
        activation: "frontend".into(),
        files: files.iter().map(|file| file.to_string()).collect(),
        declaring_file: root.join("workspace.omni.yaml"),
    }
}

#[tokio::test]
async fn apply_resolves_declarations_and_project_paths_separately() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(
        root,
        "configs/base/common.omni.yaml",
        r#"
tasks:
  build:
    cache:
      key:
        files:
          include:
            append: ["@project/src/**", "@workspace/shared/**"]
"#,
    );
    write(
        root,
        "configs/javascript.omni.yaml",
        r#"
extends: ./base/common.omni.yaml
tasks:
  build:
    description: applied
  lint:
    cache:
      enabled: true
"#,
    );

    let report = apply_files(
        &RealSys,
        root,
        &project,
        &inferred(&["build"]),
        &[selection(root, &["./configs/javascript.omni.yaml"])],
    )
    .await
    .unwrap();

    assert_eq!(report.layers.len(), 2, "{report:?}");
    assert_eq!(
        report.layers[0].file(),
        &OmniPath::from(root.join("configs/base/common.omni.yaml"))
    );
    assert_eq!(
        report.layers[1].file(),
        &OmniPath::from(root.join("configs/javascript.omni.yaml"))
    );
    for layer in &report.layers {
        assert!(
            layer.layer().extends.is_absent(),
            "apply must not enter the project extension graph"
        );
        assert!(!layer.layer().base);
        assert!(layer.layer().inference.is_absent());
    }

    let base = &report.layers[0];
    let files = base
        .layer()
        .tasks
        .as_value()
        .unwrap()
        .as_map()
        .get(&omni_configurations::scoped_task_key("frontend", "build"))
        .expect("scoped build");
    let TaskLayer::Normal(declarations) = files else {
        panic!("normal task");
    };
    let key = declarations
        .first_task()
        .unwrap()
        .cache
        .as_value()
        .unwrap()
        .key
        .as_value()
        .unwrap();
    let omni_glob_config::MergeGlobLayer::IncludeAndExclude { include, .. } =
        key.files.as_value().unwrap()
    else {
        panic!("resolved globs");
    };
    let omni_config_types::MergeSingleOrMany::List(patterns) =
        include.as_value().unwrap()
    else {
        panic!("list side");
    };
    let paths: Vec<String> = patterns
        .as_vec()
        .iter()
        .map(std::string::ToString::to_string)
        .collect();
    assert_eq!(
        paths,
        vec![
            format!("{}/src/**", project.to_string_lossy().replace('\\', "/")),
            "@workspace/shared/**".to_string(),
        ]
    );

    assert!(
        report.skipped.iter().any(|skip| {
            skip.task == "lint"
                && skip.reason == ApplySkipReason::TaskNotInferred
        }),
        "{:?}",
        report.skipped
    );
    assert!(!report.layers.iter().any(|layer| {
        layer
            .layer()
            .tasks
            .as_value()
            .unwrap()
            .as_map()
            .contains_key(&omni_configurations::scoped_task_key(
                "frontend", "lint",
            ))
    }));
}

#[tokio::test]
async fn apply_omits_only_absent_own_and_upstream_targets_and_keeps_the_operation()
 {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(
        root,
        "configs/apply.omni.yaml",
        r#"
tasks:
  test:
    dependencies:
      replace: [build, missing]
    with:
      append: ["^watch"]
"#,
    );

    let report = apply_files(
        &RealSys,
        root,
        &project,
        &inferred(&["test"]),
        &[selection(root, &["./configs/apply.omni.yaml"])],
    )
    .await
    .unwrap();

    let layer = &report.layers[0];
    let tasks = layer.layer().tasks.as_value().unwrap().as_map();
    let TaskLayer::Normal(declarations) =
        &tasks[&omni_configurations::scoped_task_key("frontend", "test")]
    else {
        panic!("normal task");
    };
    let task = declarations.first_task().unwrap();
    let dependencies = task.dependencies.as_value().unwrap();
    assert!(dependencies.is_replace(), "the empty replace is preserved");
    assert!(dependencies.as_vec().is_empty());
    assert!(task.with.as_value().unwrap().as_vec().is_empty());

    assert!(report.skipped.iter().any(|skip| {
        skip.reference.as_deref() == Some("missing")
            && skip.reason == ApplySkipReason::DependencyTargetNotInferred
    }));
    assert!(
        report.skipped.iter().any(|skip| {
            skip.reference.as_deref() == Some("watch")
                && skip.reason == ApplySkipReason::DependencyTargetNotInferred
        }),
        "{:?}",
        report.skipped
    );
}

#[tokio::test]
async fn apply_binds_retained_unqualified_references_to_the_activation() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(
        root,
        "configs/apply.omni.yaml",
        r#"
tasks:
  test:
    dependencies: [build]
    with: ["^watch"]
"#,
    );

    let report = apply_files(
        &RealSys,
        root,
        &project,
        &inferred(&["build", "test", "watch"]),
        &[selection(root, &["./configs/apply.omni.yaml"])],
    )
    .await
    .unwrap();

    let layer = &report.layers[0];
    let tasks = layer.layer().tasks.as_value().unwrap().as_map();
    let TaskLayer::Normal(declarations) =
        &tasks[&omni_configurations::scoped_task_key("frontend", "test")]
    else {
        panic!("normal task");
    };
    let task = declarations.first_task().unwrap();
    assert_eq!(
        task.dependencies.as_value().unwrap().as_vec(),
        &vec![TaskDependencyConfiguration::ScopedOwn {
            plugin: "frontend".into(),
            task: "build".into(),
        }]
    );
    assert_eq!(
        task.with.as_value().unwrap().as_vec(),
        &vec![TaskDependencyConfiguration::ScopedUpstream {
            plugin: "frontend".into(),
            task: "watch".into(),
        }]
    );
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);
}

#[tokio::test]
async fn an_unmatched_task_patch_cannot_create_a_task_or_edit_another_activation()
 {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(
        root,
        "configs/apply.omni.yaml",
        r#"
tasks:
  build:
    description: frontend only
  "native::build":
    description: explicit cross-plugin
"#,
    );

    let report = apply_files(
        &RealSys,
        root,
        &project,
        &inferred(&["build"]),
        &[selection(root, &["./configs/apply.omni.yaml"])],
    )
    .await
    .unwrap();

    let tasks = report.layers[0].layer().tasks.as_value().unwrap().as_map();
    assert!(tasks.contains_key(&omni_configurations::scoped_task_key(
        "frontend", "build"
    )));
    assert!(
        !tasks.contains_key(&omni_configurations::scoped_task_key(
            "native", "build"
        )),
        "the applied file cannot define another activation's task"
    );
    assert!(
        report
            .skipped
            .iter()
            .any(|skip| skip.task == "native::build")
    );
}

#[tokio::test]
async fn apply_files_outside_the_workspace_are_rejected() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("ws");
    fs::create_dir_all(&root).unwrap();
    write(&root, "workspace.omni.yaml", "name: ws\n");
    let outside = dir.path().join("outside.omni.yaml");
    fs::write(&outside, "tasks: {}\n").unwrap();

    let error = apply_files(
        &RealSys,
        &root,
        &root.join("packages/web"),
        &inferred(&[]),
        &[ApplySelection {
            activation: "frontend".into(),
            files: vec!["../outside.omni.yaml".into()],
            declaring_file: root.join("workspace.omni.yaml"),
        }],
    )
    .await
    .unwrap_err();
    assert!(
        matches!(error, omni_plugin_host::ApplyError::OutsideWorkspace { .. }),
        "{error:?}"
    );
}

#[tokio::test]
async fn an_applied_task_patch_composes_above_the_inferred_task() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(
        root,
        "configs/apply.omni.yaml",
        r#"
tasks:
  build:
    description: applied
    dependencies:
      replace: []
"#,
    );
    let report = apply_files(
        &RealSys,
        root,
        &project,
        &inferred(&["build"]),
        &[selection(root, &["./configs/apply.omni.yaml"])],
    )
    .await
    .unwrap();

    let plugin: ProjectLayer = serde_json::from_str(
        r#"{"tasks":{"frontend::build":{"exec":"echo","description":"plugin","dependencies":["^x"]}}}"#,
    )
    .unwrap();
    let composed = omni_configurations::compose_ordered(
        OmniPath::new("packages/web"),
        &[ContributorId::new("frontend")],
        vec![Contribution {
            id: ContributorId::new("frontend"),
            layer: plugin,
            base_dir: OmniPath::new("packages/web"),
            enabled: Vec::new(),
        }],
        {
            let mut layers = report.layers;
            layers.push(LoadedLayer::from_file(
                OmniPath::new("packages/web/project.omni.yaml"),
                OmniPath::new("packages/web"),
                serde_json::from_str::<ProjectLayer>(r#"{"name":"web"}"#)
                    .unwrap(),
            ));
            layers
        },
    )
    .unwrap();
    let finalized = composed.layer.finalize_composed().unwrap();
    let task = finalized
        .config
        .tasks
        .as_map()
        .get("frontend::build")
        .unwrap();
    assert_eq!(
        task.exec,
        Some(omni_command_config::CommandConfig::Shell("echo".into()))
    );
    assert_eq!(task.description.as_deref(), Some("applied"));
    assert!(task.dependencies.as_vec().is_empty());
}

#[tokio::test]
async fn a_malformed_applied_file_still_fails() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(root, "configs/bad.omni.yaml", "tasks: [not-an-object]\n");

    let error = apply_files(
        &RealSys,
        root,
        &project,
        &inferred(&["build"]),
        &[selection(root, &["./configs/bad.omni.yaml"])],
    )
    .await
    .unwrap_err();
    assert!(matches!(error, omni_plugin_host::ApplyError::Load { .. }));
}

#[tokio::test]
async fn applied_task_map_operators_are_preserved() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(
        root,
        "configs/apply.omni.yaml",
        r#"
tasks:
  replace:
    build:
      description: applied
"#,
    );
    let report = apply_files(
        &RealSys,
        root,
        &project,
        &inferred(&["build"]),
        &[selection(root, &["./configs/apply.omni.yaml"])],
    )
    .await
    .unwrap();
    let tasks = report.layers[0].layer().tasks.as_value().unwrap();
    assert!(tasks.is_replace(), "the applied task-map operator survives");
}

#[tokio::test]
async fn two_applied_keys_targeting_one_task_are_an_error() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(
        root,
        "configs/apply.omni.yaml",
        r#"
tasks:
  build:
    description: first
  "frontend::build":
    description: second
"#,
    );
    let error = apply_files(
        &RealSys,
        root,
        &project,
        &inferred(&["build"]),
        &[selection(root, &["./configs/apply.omni.yaml"])],
    )
    .await
    .unwrap_err();
    assert!(
        matches!(
            error,
            omni_plugin_host::ApplyError::DuplicateAppliedTask { .. }
        ),
        "{error:?}"
    );
}

#[tokio::test]
async fn applied_cross_project_unqualified_components_bind_to_the_activation() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(
        root,
        "configs/apply.omni.yaml",
        r#"
tasks:
  test:
    dependencies: ["common#build"]
"#,
    );
    let report = apply_files(
        &RealSys,
        root,
        &project,
        &inferred(&["test"]),
        &[selection(root, &["./configs/apply.omni.yaml"])],
    )
    .await
    .unwrap();
    let tasks = report.layers[0].layer().tasks.as_value().unwrap().as_map();
    let TaskLayer::Normal(declarations) =
        &tasks[&omni_configurations::scoped_task_key("frontend", "test")]
    else {
        panic!("normal task");
    };
    assert_eq!(
        declarations
            .first_task()
            .unwrap()
            .dependencies
            .as_value()
            .unwrap()
            .as_vec(),
        &vec![TaskDependencyConfiguration::ScopedExplicitProject {
            project: "common".into(),
            plugin: "frontend".into(),
            task: "build".into(),
        }]
    );
}

#[tokio::test]
async fn an_applied_escaped_literal_key_targets_the_activation_literal_task() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(
        root,
        "configs/apply.omni.yaml",
        r#"
tasks:
  'frontend\:\:build':
    description: literal patch
"#,
    );
    let mut inferred_tasks = BTreeMap::new();
    inferred_tasks.insert(
        "x".to_string(),
        BTreeSet::from([omni_configurations::scoped_task_key(
            "x",
            "frontend::build",
        )]),
    );
    let report = apply_files(
        &RealSys,
        root,
        &project,
        &inferred_tasks,
        &[ApplySelection {
            activation: "x".into(),
            files: vec!["./configs/apply.omni.yaml".into()],
            declaring_file: root.join("workspace.omni.yaml"),
        }],
    )
    .await
    .unwrap();
    let tasks = report.layers[0].layer().tasks.as_value().unwrap().as_map();
    let literal =
        &tasks[&omni_configurations::scoped_task_key("x", "frontend::build")];
    let TaskLayer::Normal(declarations) = literal else {
        panic!("normal task");
    };
    assert_eq!(
        declarations
            .first_task()
            .unwrap()
            .description
            .as_value()
            .unwrap(),
        &Some("literal patch".to_string())
    );
    assert!(
        !tasks.contains_key(&omni_configurations::scoped_task_key(
            "frontend", "build"
        )),
        "the literal key must not patch the scoped frontend task"
    );
}

#[tokio::test]
async fn an_applied_dependency_subtraction_is_activation_local_before_combination()
 {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(
        root,
        "configs/frontend.omni.yaml",
        r#"
dependencies:
  replace: [d]
"#,
    );
    let report = apply_files(
        &RealSys,
        root,
        &project,
        &inferred(&["build"]),
        &[selection(root, &["./configs/frontend.omni.yaml"])],
    )
    .await
    .unwrap();

    let root_id =
        omni_plugin::ProjectRootId::try_from("packages/web".to_string())
            .unwrap();
    let composed = omni_plugin_host::ComposedContribution::new(
        root_id,
        vec![
            omni_plugin_host::ActivationContribution {
                activation: "frontend".into(),
                canonical_name: "@omni/javascript".into(),
                contribution: serde_json::from_value(serde_json::json!({
                    "name":"web",
                    "dependencies":[{"project_root":"packages/a"}],
                    "tasks":{"build":{"exec":{"kind":"shell","shell":"a"}}}
                }))
                .unwrap(),
            },
            omni_plugin_host::ActivationContribution {
                activation: "native".into(),
                canonical_name: "@omni/rust".into(),
                contribution: serde_json::from_value(serde_json::json!({
                    "name":"web",
                    "tasks":{"build":{"exec":{"kind":"shell","shell":"b"}}}
                }))
                .unwrap(),
            },
        ],
    )
    .with_applied(BTreeMap::from([("frontend".into(), report.layers)]));
    let p = omni_plugin_host::compose_project(
        &composed,
        &OmniPath::new("packages/web"),
        vec![LoadedLayer::from_file(
            OmniPath::new("packages/web/project.omni.yaml"),
            OmniPath::new("packages/web"),
            serde_json::from_str::<ProjectLayer>(
                r#"{"name":"web","tasks":{"build":{"alias":"frontend::build"}}}"#,
            )
            .unwrap(),
        )],
    )
    .unwrap()
    .layer
    .finalize_composed()
    .unwrap();
    assert_eq!(p.config.dependencies.to_vec_inner(), ["d"]);
    assert!(p.config.tasks.as_map().contains_key("frontend::build"));
    assert!(p.config.tasks.as_map().contains_key("native::build"));
}

#[tokio::test]
async fn applied_project_fields_and_task_patches_keep_inferred_fallbacks() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(
        root,
        "configs/frontend.omni.yaml",
        r#"
description: applied
cache:
  enabled: true
tasks:
  build:
    description: patched
"#,
    );
    let report = apply_files(
        &RealSys,
        root,
        &project,
        &inferred(&["build"]),
        &[selection(root, &["./configs/frontend.omni.yaml"])],
    )
    .await
    .unwrap();
    let root_id =
        omni_plugin::ProjectRootId::try_from("packages/web".to_string())
            .unwrap();
    let composed = omni_plugin_host::ComposedContribution::new(
        root_id,
        vec![
            omni_plugin_host::ActivationContribution {
                activation: "frontend".into(),
                canonical_name: "@omni/javascript".into(),
                contribution: serde_json::from_value(serde_json::json!({
                    "name":"web",
                    "tasks":{"build":{"exec":{"kind":"shell","shell":"a"}}}
                }))
                .unwrap(),
            },
            omni_plugin_host::ActivationContribution {
                activation: "native".into(),
                canonical_name: "@omni/rust".into(),
                contribution: serde_json::from_value(serde_json::json!({
                    "name":"web",
                    "tasks":{"build":{"exec":{"kind":"shell","shell":"b"}}}
                }))
                .unwrap(),
            },
        ],
    )
    .with_applied(BTreeMap::from([("frontend".into(), report.layers)]));
    let p = omni_plugin_host::compose_project(
        &composed,
        &OmniPath::new("packages/web"),
        vec![LoadedLayer::from_file(
            OmniPath::new("packages/web/project.omni.yaml"),
            OmniPath::new("packages/web"),
            serde_json::from_str::<ProjectLayer>(
                r#"{"name":"web","tasks":{"build":{"alias":"frontend::build"}}}"#,
            )
            .unwrap(),
        )],
    )
    .unwrap()
    .layer
    .finalize_composed()
    .unwrap();
    assert_eq!(p.config.description.as_deref(), Some("applied"));
    assert_eq!(
        p.config.tasks.as_map()["frontend::build"]
            .description
            .as_deref(),
        Some("patched")
    );
    assert_eq!(
        p.task_cache_enabled["frontend::build"].source,
        omni_configurations::CacheEnabledSource::ProjectExplicit
    );
    assert!(p.task_cache_enabled["native::build"].value);
}

#[tokio::test]
async fn an_applied_dependency_replacement_removes_the_missing_root() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(
        root,
        "configs/frontend.omni.yaml",
        "dependencies: {replace: [d]}\n",
    );
    let report = apply_files(
        &RealSys,
        root,
        &project,
        &inferred(&["build"]),
        &[selection(root, &["./configs/frontend.omni.yaml"])],
    )
    .await
    .unwrap();
    let root_id =
        omni_plugin::ProjectRootId::try_from("packages/web".to_string())
            .unwrap();
    let composed = omni_plugin_host::ComposedContribution::new(
        root_id,
        vec![omni_plugin_host::ActivationContribution {
            activation: "frontend".into(),
            canonical_name: "@omni/javascript".into(),
            contribution: serde_json::from_value(serde_json::json!({
                "name":"web",
                "dependencies":[{"project_root":"packages/unused"}],
                "tasks":{"build":{"exec":{"kind":"shell","shell":"a"}}}
            }))
            .unwrap(),
        }],
    )
    .with_applied(BTreeMap::from([("frontend".into(), report.layers)]));
    let activated = omni_plugin_host::compose_activations(
        &composed,
        &OmniPath::new("packages/web"),
    )
    .unwrap();
    assert!(activated.root_dependencies.is_empty());
    assert!(
        omni_plugin_host::resolve_root_dependencies_with_origins(
            &activated.root_dependencies,
            &activated.root_dependency_origins,
            &BTreeMap::new(),
        )
        .unwrap()
        .is_empty()
    );
}

#[tokio::test]
async fn applied_extends_operands_bind_to_the_activation() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(
        root,
        "configs/apply.omni.yaml",
        r#"
tasks:
  build:
    extends: base
"#,
    );
    let report = apply_files(
        &RealSys,
        root,
        &project,
        &inferred(&["build", "base"]),
        &[selection(root, &["./configs/apply.omni.yaml"])],
    )
    .await
    .unwrap();
    let tasks = report.layers[0].layer().tasks.as_value().unwrap().as_map();
    let TaskLayer::Normal(declarations) =
        &tasks[&omni_configurations::scoped_task_key("frontend", "build")]
    else {
        panic!("normal task");
    };
    assert_eq!(
        declarations
            .first_task()
            .unwrap()
            .extends
            .as_value()
            .unwrap()
            .to_vec(),
        vec!["frontend::base".to_string()]
    );
}

#[tokio::test]
async fn an_applied_append_task_patch_composes_through_the_host_layer() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(
        root,
        "configs/apply.omni.yaml",
        r#"
tasks:
  build:
    dependencies:
      append: ["^test"]
"#,
    );
    let report = apply_files(
        &RealSys,
        root,
        &project,
        &inferred(&["build", "test"]),
        &[selection(root, &["./configs/apply.omni.yaml"])],
    )
    .await
    .unwrap();
    let root_id =
        omni_plugin::ProjectRootId::try_from("packages/web".to_string())
            .unwrap();
    let composed = omni_plugin_host::ComposedContribution::new(
        root_id,
        vec![omni_plugin_host::ActivationContribution {
            activation: "frontend".into(),
            canonical_name: "@omni/javascript".into(),
            contribution: serde_json::from_value(serde_json::json!({
                "name":"web",
                "tasks":{
                    "build":{"exec":{"kind":"shell","shell":"a"}},
                    "test":{"exec":{"kind":"shell","shell":"t"}}
                }
            }))
            .unwrap(),
        }],
    )
    .with_applied(BTreeMap::from([("frontend".into(), report.layers)]));
    let p = omni_plugin_host::compose_project(
        &composed,
        &OmniPath::new("packages/web"),
        vec![LoadedLayer::from_file(
            OmniPath::new("packages/web/project.omni.yaml"),
            OmniPath::new("packages/web"),
            serde_json::from_str::<ProjectLayer>(r#"{"name":"web"}"#).unwrap(),
        )],
    )
    .unwrap()
    .layer
    .finalize_composed()
    .unwrap();
    let build = &p.config.tasks.as_map()["frontend::build"];
    assert!(build.dependencies.as_vec().iter().any(|dependency| {
        matches!(
            dependency,
            TaskDependencyConfiguration::ScopedUpstream { plugin, task }
                if plugin == "frontend" && task == "test"
        )
    }));
}

#[tokio::test]
async fn applied_replace_then_append_does_not_keep_the_replaced_root() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(
        root,
        "configs/one.omni.yaml",
        "dependencies: {replace: [d]}\n",
    );
    write(
        root,
        "configs/two.omni.yaml",
        "dependencies: {append: [e]}\n",
    );
    let report = apply_files(
        &RealSys,
        root,
        &project,
        &inferred(&["build"]),
        &[selection(
            root,
            &["./configs/one.omni.yaml", "./configs/two.omni.yaml"],
        )],
    )
    .await
    .unwrap();
    let root_id =
        omni_plugin::ProjectRootId::try_from("packages/web".to_string())
            .unwrap();
    let composed = omni_plugin_host::ComposedContribution::new(
        root_id,
        vec![omni_plugin_host::ActivationContribution {
            activation: "frontend".into(),
            canonical_name: "@omni/javascript".into(),
            contribution: serde_json::from_value(serde_json::json!({
                "name":"web",
                "dependencies":[{"project_root":"packages/a"}],
                "tasks":{"build":{"exec":{"kind":"shell","shell":"a"}}}
            }))
            .unwrap(),
        }],
    )
    .with_applied(BTreeMap::from([("frontend".into(), report.layers)]));
    let p = omni_plugin_host::compose_project(
        &composed,
        &OmniPath::new("packages/web"),
        Vec::new(),
    )
    .unwrap()
    .layer
    .finalize_composed()
    .unwrap();
    assert_eq!(p.config.dependencies.to_vec_inner(), ["d", "e"]);
}

#[tokio::test]
async fn applied_cache_enablement_null_clears_an_earlier_opinion() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(root, "configs/one.omni.yaml", "cache: {enabled: true}\n");
    write(root, "configs/two.omni.yaml", "cache: {enabled: null}\n");
    let report = apply_files(
        &RealSys,
        root,
        &project,
        &inferred(&["build"]),
        &[selection(
            root,
            &["./configs/one.omni.yaml", "./configs/two.omni.yaml"],
        )],
    )
    .await
    .unwrap();
    let root_id =
        omni_plugin::ProjectRootId::try_from("packages/web".to_string())
            .unwrap();
    let composed = omni_plugin_host::ComposedContribution::new(
        root_id,
        vec![omni_plugin_host::ActivationContribution {
            activation: "frontend".into(),
            canonical_name: "@omni/javascript".into(),
            contribution: serde_json::from_value(serde_json::json!({
                "name":"web",
                "tasks":{"build":{"exec":{"kind":"shell","shell":"a"}}}
            }))
            .unwrap(),
        }],
    )
    .with_applied(BTreeMap::from([("frontend".into(), report.layers)]));
    let p = omni_plugin_host::compose_project(
        &composed,
        &OmniPath::new("packages/web"),
        Vec::new(),
    )
    .unwrap()
    .layer
    .finalize_composed()
    .unwrap();
    assert_eq!(
        p.task_cache_enabled["frontend::build"].source,
        omni_configurations::CacheEnabledSource::HostFallback
    );
    assert!(!p.task_cache_enabled["frontend::build"].value);
}

#[tokio::test]
async fn apply_report_keeps_layers_grouped_by_activation() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(root, "configs/shared.omni.yaml", "description: shared\n");
    let report = apply_files(
        &RealSys,
        root,
        &project,
        &BTreeMap::new(),
        &[
            ApplySelection {
                activation: "frontend".into(),
                files: vec!["./configs/shared.omni.yaml".into()],
                declaring_file: root.join("workspace.omni.yaml"),
            },
            ApplySelection {
                activation: "native".into(),
                files: vec!["./configs/shared.omni.yaml".into()],
                declaring_file: root.join("workspace.omni.yaml"),
            },
        ],
    )
    .await
    .unwrap();
    assert_eq!(report.by_activation.len(), 2);
    assert_eq!(report.by_activation["frontend"].len(), 1);
    assert_eq!(report.by_activation["native"].len(), 1);
}

#[tokio::test]
async fn into_contribution_keeps_authored_dependencies() {
    let activated = omni_plugin_host::compose_activations(
        &omni_plugin_host::ComposedContribution::new(
            omni_plugin::ProjectRootId::try_from("packages/web".to_string())
                .unwrap(),
            vec![omni_plugin_host::ActivationContribution {
                activation: "frontend".into(),
                canonical_name: "@omni/javascript".into(),
                contribution: serde_json::from_value(serde_json::json!({
                    "name":"web",
                    "dependencies":[{"project_root":"packages/a"}]
                }))
                .unwrap(),
            }],
        ),
        &OmniPath::new("packages/web"),
    )
    .unwrap();
    let contribution =
        activated.into_contribution(OmniPath::new("packages/web"));
    assert!(contribution.layer.dependencies.is_value());
}

#[tokio::test]
async fn applied_tasks_replace_discards_the_replaced_task_defaults() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(
        root,
        "configs/apply.omni.yaml",
        r#"
tasks:
  replace:
    build:
      description: replacement
"#,
    );
    let report = apply_files(
        &RealSys,
        root,
        &project,
        &inferred(&["build"]),
        &[selection(root, &["./configs/apply.omni.yaml"])],
    )
    .await
    .unwrap();
    let defaults = omni_plugin_host::parse_defaults(&serde_json::json!({
        "tasks": {"cache": {"enabled": true}}
    }))
    .unwrap();
    let mut composed = omni_plugin_host::ComposedContribution::new(
        omni_plugin::ProjectRootId::try_from("packages/web".to_string())
            .unwrap(),
        vec![omni_plugin_host::ActivationContribution {
            activation: "frontend".into(),
            canonical_name: "@omni/javascript".into(),
            contribution: serde_json::from_value(serde_json::json!({
                "name":"web",
                "tasks":{"build":{"exec":{"kind":"shell","shell":"a"}}}
            }))
            .unwrap(),
        }],
    );
    composed.defaults.insert("frontend".into(), defaults);
    composed = composed
        .with_applied(BTreeMap::from([("frontend".into(), report.layers)]));
    let p = omni_plugin_host::compose_project(
        &composed,
        &OmniPath::new("packages/web"),
        Vec::new(),
    )
    .unwrap()
    .layer
    .finalize_composed()
    .unwrap();
    assert_eq!(
        p.task_cache_enabled["frontend::build"].source,
        omni_configurations::CacheEnabledSource::HostFallback
    );
    assert!(p.task_cache_enabled["frontend::build"].value);
}

#[tokio::test]
async fn an_unqualified_patch_skip_reports_the_authored_key() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(
        root,
        "configs/apply.omni.yaml",
        r#"
tasks:
  lint:
    cache:
      enabled: true
"#,
    );
    let report = apply_files(
        &RealSys,
        root,
        &project,
        &inferred(&["build"]),
        &[selection(root, &["./configs/apply.omni.yaml"])],
    )
    .await
    .unwrap();
    let skip = report
        .skipped
        .iter()
        .find(|skip| skip.reason == ApplySkipReason::TaskNotInferred)
        .expect("skip");
    assert_eq!(skip.task, "lint");
}

#[tokio::test]
async fn a_relative_workspace_root_accepts_in_workspace_apply_files() {
    let cwd = std::env::current_dir().unwrap();
    let dir = TempDir::new_in(&cwd).unwrap();
    let root = dir.path();
    let relative_root = root.strip_prefix(&cwd).unwrap();
    write(
        root,
        "configs/apply.omni.yaml",
        r#"
tasks:
  build:
    description: applied
"#,
    );

    let report = apply_files(
        &RealSys,
        relative_root,
        &root.join("packages/web"),
        &inferred(&["build"]),
        &[ApplySelection {
            activation: "frontend".into(),
            files: vec!["./configs/apply.omni.yaml".into()],
            declaring_file: relative_root.join("workspace.omni.yaml"),
        }],
    )
    .await
    .unwrap();
    assert_eq!(report.layers.len(), 1, "{report:?}");
}

#[tokio::test]
async fn an_applied_replace_that_removes_an_enabled_plugin_task_composes() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(
        root,
        "configs/apply.omni.yaml",
        r#"
tasks:
  build:
    inherit: false
"#,
    );
    let report = apply_files(
        &RealSys,
        root,
        &project,
        &inferred(&["build", "lint"]),
        &[selection(root, &["./configs/apply.omni.yaml"])],
    )
    .await
    .unwrap();
    let composed = omni_plugin_host::ComposedContribution::new(
        omni_plugin::ProjectRootId::try_from("packages/web".to_string())
            .unwrap(),
        vec![omni_plugin_host::ActivationContribution {
            activation: "frontend".into(),
            canonical_name: "@omni/javascript".into(),
            contribution: serde_json::from_value(serde_json::json!({
                "name":"web",
                "tasks":{
                    "build":{
                        "exec":{"kind":"shell","shell":"a"},
                        "cache":{"enabled":true}
                    },
                    "lint":{
                        "exec":{"kind":"shell","shell":"b"},
                        "cache":{"enabled":false}
                    }
                }
            }))
            .unwrap(),
        }],
    )
    .with_applied(BTreeMap::from([("frontend".into(), report.layers)]));
    let p = omni_plugin_host::compose_project(
        &composed,
        &OmniPath::new("packages/web"),
        Vec::new(),
    )
    .unwrap()
    .layer
    .finalize_composed()
    .unwrap();
    assert!(!p.config.tasks.as_map().contains_key("frontend::build"));
    assert!(p.config.tasks.as_map().contains_key("frontend::lint"));
    assert_eq!(
        p.task_cache_enabled["frontend::lint"].source,
        omni_configurations::CacheEnabledSource::Plugin,
        "the surviving plugin task keeps its task-scoped enablement"
    );
    assert!(!p.task_cache_enabled["frontend::lint"].value);
}

#[tokio::test]
async fn escaped_literal_refs_in_applied_files_scope_to_the_activation() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let project = root.join("packages/web");
    write(
        root,
        "configs/apply.omni.yaml",
        r#"
tasks:
  build:
    dependencies: ["build\\:\\:debug"]
    with: ["build\\:\\:debug"]
"#,
    );
    let report = apply_files(
        &RealSys,
        root,
        &project,
        &inferred(&["build", "build::debug"]),
        &[selection(root, &["./configs/apply.omni.yaml"])],
    )
    .await
    .unwrap();
    assert!(report.skipped.is_empty(), "{:?}", report.skipped);
    let mut layer = report.layers[0].layer().clone();
    let task = layer
        .tasks
        .as_value_mut()
        .unwrap()
        .as_map_mut()
        .values_mut()
        .next()
        .unwrap();
    let declaration = task.declarations_mut().into_iter().next().unwrap();
    for list in [&declaration.dependencies, &declaration.with] {
        let reference = list.as_value().unwrap().as_vec()[0].clone();
        assert!(
            matches!(
                &reference,
                omni_configurations::TaskDependencyConfiguration::ScopedOwn {
                    plugin,
                    task,
                } if plugin == "frontend" && task == "build::debug"
            ),
            "{reference:?}"
        );
    }
}
