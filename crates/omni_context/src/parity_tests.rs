//! Zero-plugin discovery parity guard.
//!
//! This test uses only APIs that exist on the groundwork baseline and after
//! P05, so the same file can run against both revisions. It pins selection,
//! loaded entries, runnable project/task names and the exclusion boundaries.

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

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn fixture(root: &Path) {
    write(
        root,
        "workspace.omni.yaml",
        "projects: [\"**\"]\n",
    );
    write(
        root,
        "nested/project-1/project.omni.yaml",
        "name: p1\ntasks:\n  build:\n    exec: echo p1\n",
    );
    write(
        root,
        "nested/project-2/project.omni.yaml",
        "name: p2\n",
    );
    // A base reached only through `extends`: not a discovered concrete file.
    write(
        root,
        "base/base.omni.yaml",
        "name: base\nbase: true\n",
    );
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
        entries
            .iter()
            .all(|entry| entry.config.name != "ignored"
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
    let paths = crate::project_discovery::ProjectDiscovery::new(
        root, &include, &[],
    )
    .discover_project_files_with_walker(&walker)
    .await
    .unwrap();
    assert_eq!(paths.len(), 3);

    let loaded = context.into_loaded().await.unwrap();
    let mut projects = loaded
        .projects()
        .iter()
        .map(|project| {
            (
                project.name.clone(),
                project
                    .tasks
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>(),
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
