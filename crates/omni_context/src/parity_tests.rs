//! Zero-plugin discovery parity guard.
//!
//! The selection/entries/projects/tasks test uses only APIs that exist on the
//! groundwork baseline and after P05, so it ran on both revisions. The
//! classification and normalized config/task_cache assertions use P05-only
//! accessors and are pinned on the branch; the plan records that caveat.

use std::path::{Path, PathBuf};

use system_traits::impls::RealSys;

use crate::{Context, test_fixture::tmp};
use omni_tracing_subscriber::TracingConfig;

fn write(root: &Path, path: &str, contents: &str) -> PathBuf {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, contents).unwrap();
    path
}

fn normalize_paths(value: &mut serde_json::Value, root: &Path) {
    let canonical =
        std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    match value {
        serde_json::Value::String(text) => {
            for root in [canonical, root.to_path_buf()] {
                let root = root.to_string_lossy();
                if text.contains(root.as_ref()) {
                    *text = text
                        .replace(root.as_ref(), "<root>")
                        .replace('\\', "/");
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                normalize_paths(item, root);
            }
        }
        serde_json::Value::Object(map) => {
            for value in map.values_mut() {
                normalize_paths(value, root);
            }
        }
        _ => {}
    }
}

fn relative(root: &Path, path: &Path) -> String {
    let root =
        std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    path.strip_prefix(&root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn fixture(root: &Path) {
    write(root, "workspace.omni.yaml", "projects: [\"**\"]\n");
    write(
        root,
        "nested/project-1/project.omni.yaml",
        "name: p1\ntasks:\n  build:\n    exec: echo p1\n",
    );
    write(root, "nested/project-2/project.omni.yaml", "name: p2\n");
    // A base reached only through `extends`: not a discovered concrete file.
    write(root, "base/base.omni.yaml", "name: base\nbase: true\n");
    write(
        root,
        "extend/project.omni.yaml",
        "name: child\nextends: ../base/base.omni.yaml\n",
    );
    write(root, ".omniignore", "ignored/**\n");
    write(root, "ignored/project.omni.yaml", "name: ignored\n");
    write(root, ".cache/project.omni.yaml", "name: cached\n");
}

fn context(root: &Path) -> Context<RealSys> {
    Context::new_with_cache_dir(
        RealSys,
        "testing",
        root,
        false,
        "workspace.omni.yaml",
        None,
        &TracingConfig::disabled(),
        Some(root.join(".cache")),
    )
    .unwrap()
}

#[cfg(all(unix, not(target_os = "macos")))]
#[tokio::test]
async fn non_utf8_explicit_project_still_loads_with_zero_plugins() {
    use std::os::unix::ffi::OsStringExt as _;

    let dir = tmp();
    let root = dir.path();
    let bad = root.join(std::ffi::OsString::from_vec(b"bad\xff".to_vec()));
    std::fs::create_dir_all(&bad).unwrap();
    std::fs::write(bad.join("project.omni.yaml"), "name: bad\n").unwrap();
    write(root, "workspace.omni.yaml", "projects: [\"**\"]\n");
    let context = context_at(root);
    let loaded = context.into_loaded().await.unwrap();

    assert_eq!(loaded.projects().len(), 1);
    assert!(loaded.project_roots().roots.is_empty());
    assert_eq!(loaded.project_roots().unindexed_explicit_files.len(), 1);
}

#[cfg(all(unix, not(target_os = "macos")))]
fn context_at(root: &Path) -> Context<RealSys> {
    context(root)
}

#[tokio::test]
async fn zero_plugin_selection_matches_the_groundwork_baseline() {
    let dir = tmp();
    let root = dir.path();
    fixture(root);
    let context = context(root);

    let entries = context.load_project_config_entries().await.unwrap();
    let mut selected = entries
        .iter()
        .filter(|entry| entry.discovered)
        .map(|entry| {
            (
                entry.config.name.clone(),
                relative(root, entry.root_dir.path().unwrap()),
                entry
                    .file_path()
                    .map(|path| relative(root, path))
                    .unwrap_or_default(),
            )
        })
        .collect::<Vec<_>>();
    selected.sort();
    assert_eq!(
        selected,
        vec![
            (
                "child".to_string(),
                "extend".to_string(),
                "extend/project.omni.yaml".to_string(),
            ),
            (
                "p1".to_string(),
                "nested/project-1".to_string(),
                "nested/project-1/project.omni.yaml".to_string(),
            ),
            (
                "p2".to_string(),
                "nested/project-2".to_string(),
                "nested/project-2/project.omni.yaml".to_string(),
            ),
        ]
    );
    assert!(
        entries
            .iter()
            .any(|entry| entry.config.name == "base" && !entry.discovered),
        "the base is loaded through extends but is not a selected project"
    );
    assert!(
        entries.iter().all(|entry| entry.config.name != "ignored"
            && entry.config.name != "cached")
    );

    // The zero-marker wrapper still returns exactly the explicit files.
    let walker = dir_walker::impls::IgnoreRealDirWalker::new_with_config(
        dir_walker::impls::IgnoreRealDirWalkerConfig::builder()
            .standard_filters(true)
            .custom_ignore_filenames(vec![".omniignore".to_string()])
            .build(),
    );
    let include = ["**".to_string()];
    let paths =
        crate::project_discovery::ProjectDiscovery::new(root, &include, &[])
            .discover_with_markers(&walker)
            .await
            .unwrap();
    assert_eq!(paths.explicit_files().len(), 3);
    assert!(paths.marker_hits().is_empty());

    let finalized = context.finalized_projects_for_parity().await.unwrap();
    let mut normalized = finalized
        .iter()
        .map(|project| {
            let mut config = serde_json::to_value(&project.config).unwrap();
            normalize_paths(&mut config, root);
            let mut cache = serde_json::to_value(&project.task_cache).unwrap();
            normalize_paths(&mut cache, root);
            (project.config.name.clone(), config, cache)
        })
        .collect::<Vec<_>>();
    normalized.sort_by(|a, b| a.0.cmp(&b.0));
    let normalized = serde_json::to_value(&normalized).unwrap();
    if std::env::var_os("UPDATE_PARITY").is_some() {
        std::fs::write(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/test_fixtures/zero_plugin_parity.json"
            ),
            serde_json::to_string_pretty(&normalized).unwrap(),
        )
        .unwrap();
    }
    let expected: serde_json::Value = serde_json::from_str(include_str!(
        "../test_fixtures/zero_plugin_parity.json"
    ))
    .unwrap();
    assert_eq!(normalized, expected, "finalized config/task_cache parity");

    let loaded = context.into_loaded().await.unwrap();
    let cache = loaded.get_cache_info("p1", "build").unwrap();
    assert!(
        cache.key_input_files.include.iter().any(|path| {
            path.to_string()
                .replace('\\', "/")
                .contains("nested/project-1/project.omni.yaml")
        }),
        "{:?}",
        cache.key_input_files
    );

    let mut projects = loaded
        .projects()
        .iter()
        .map(|project| {
            (
                project.name.clone(),
                project.tasks.keys().cloned().collect::<Vec<_>>(),
            )
        })
        .collect::<Vec<_>>();
    projects.sort();
    assert_eq!(
        projects,
        vec![
            ("child".to_string(), vec![]),
            ("p1".to_string(), vec!["build".to_string()]),
            ("p2".to_string(), vec![]),
        ]
    );
}

#[tokio::test]
async fn zero_plugin_classification_and_config_snapshot() {
    let dir = tmp();
    let root = dir.path();
    fixture(root);
    let context = context(root);

    let loaded = context.clone().into_loaded().await.unwrap();
    let mut kinds = loaded
        .project_roots()
        .roots
        .iter()
        .map(|root| (root.root.to_string(), root.kind))
        .collect::<Vec<_>>();
    kinds.sort();
    assert_eq!(
        kinds,
        vec![
            ("extend".to_string(), crate::RootKind::ExplicitOnly),
            (
                "nested/project-1".to_string(),
                crate::RootKind::ExplicitOnly
            ),
            (
                "nested/project-2".to_string(),
                crate::RootKind::ExplicitOnly
            ),
        ]
    );

    let finalized = context.finalized_projects_for_parity().await.unwrap();
    let mut normalized = finalized
        .iter()
        .map(|project| {
            let mut config = serde_json::to_value(&project.config).unwrap();
            normalize_paths(&mut config, root);
            let mut cache = serde_json::to_value(&project.task_cache).unwrap();
            normalize_paths(&mut cache, root);
            (project.config.name.clone(), config, cache)
        })
        .collect::<Vec<_>>();
    normalized.sort_by(|a, b| a.0.cmp(&b.0));
    let normalized = serde_json::to_value(&normalized).unwrap();
    let expected: serde_json::Value = serde_json::from_str(include_str!(
        "../test_fixtures/zero_plugin_parity.json"
    ))
    .unwrap();
    assert_eq!(normalized, expected);
}

#[tokio::test]
async fn an_empty_plugins_list_matches_an_absent_one() {
    let mut loaded = Vec::new();
    for workspace in
        ["projects: [\"**\"]\n", "projects: [\"**\"]\nplugins: []\n"]
    {
        let dir = tmp();
        let root = dir.path();
        fixture(root);
        write(root, "workspace.omni.yaml", workspace);
        let finalized =
            context(root).finalized_projects_for_parity().await.unwrap();
        let mut normalized = finalized
            .iter()
            .map(|project| {
                let mut config = serde_json::to_value(&project.config).unwrap();
                normalize_paths(&mut config, root);
                let mut cache =
                    serde_json::to_value(&project.task_cache).unwrap();
                normalize_paths(&mut cache, root);
                (project.config.name.clone(), config, cache)
            })
            .collect::<Vec<_>>();
        normalized.sort_by(|a, b| a.0.cmp(&b.0));
        loaded.push(serde_json::to_value(&normalized).unwrap());
    }
    assert_eq!(loaded[0], loaded[1]);
}
