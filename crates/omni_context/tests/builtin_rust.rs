//! RFC 0024 P11: the Rust adapter (`@omni/rust`, package system `cargo`).

use std::path::Path;

use omni_context::Context;
use omni_plugin::Claim;
use omni_tracing_subscriber::TracingConfig;
use system_traits::impls::RealSys;

fn write(root: &Path, path: &str, contents: &str) {
    let path = root.join(path);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, contents).unwrap();
}

fn workspace(root: &Path, projects: &str) {
    write(
        root,
        "workspace.omni.yaml",
        &format!(
            "projects:\n{projects}\nplugins:\n  - source: builtin\n    name: \"@omni/rust\"\n"
        ),
    );
}

async fn load(root: &Path) -> omni_context::LoadedContext<RealSys> {
    Context::new(
        RealSys,
        "dev",
        root,
        false,
        ".omni",
        None,
        &TracingConfig::disabled(),
    )
    .unwrap()
    .with_builtin_plugin_discovery()
    .unwrap()
    .into_loaded()
    .await
    .unwrap()
}

#[tokio::test]
async fn a_virtual_workspace_root_is_declined_and_members_are_projects() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - crates/*");
    write(
        tmp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\"]\nresolver = \"3\"\n",
    );
    write(
        tmp.path(),
        "Cargo.lock",
        "version = 3\n\n[[package]]\nname = \"core\"\nversion = \"0.1.0\"\n",
    );
    write(
        tmp.path(),
        "crates/core/Cargo.toml",
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    let loaded = load(tmp.path()).await;
    assert_eq!(loaded.projects().len(), 1);
    assert_eq!(loaded.projects()[0].name, "core");
    let claims = &loaded.retained_discovery().expect("runtime").claims;
    assert!(claims.iter().any(|stored| matches!(
        &stored.claim,
        Claim::PackageIdentity { name, .. } if name == "core"
    )));
    assert!(claims.iter().any(|stored| matches!(
        &stored.claim,
        Claim::WorkspaceMembership { workspace_root, member_root, .. }
            if workspace_root.as_str() == "." && member_root.as_str() == "crates/core"
    )));
}

#[tokio::test]
async fn cargo_lock_v3_and_v4_are_accepted_and_unknown_versions_fail() {
    for version in [3, 4] {
        let tmp = tempfile::tempdir().unwrap();
        workspace(tmp.path(), "  - crates/*");
        write(
            tmp.path(),
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/*\"]\n",
        );
        write(tmp.path(), "Cargo.lock", &format!("version = {version}\n"));
        write(
            tmp.path(),
            "crates/core/Cargo.toml",
            "[package]\nname = \"core\"\nversion = \"0.1.0\"\n",
        );
        let loaded = load(tmp.path()).await;
        assert_eq!(loaded.projects()[0].name, "core");
    }

    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - crates/*");
    write(
        tmp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\"]\n",
    );
    write(tmp.path(), "Cargo.lock", "version = 99\n");
    write(
        tmp.path(),
        "crates/core/Cargo.toml",
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\n",
    );
    let error = Context::new(
        RealSys,
        "dev",
        tmp.path(),
        false,
        ".omni",
        None,
        &TracingConfig::disabled(),
    )
    .unwrap()
    .with_builtin_plugin_discovery()
    .unwrap()
    .into_loaded()
    .await
    .expect_err("unknown Cargo.lock version");
    assert!(format!("{error}").contains("Cargo.lock"), "{error}");
}

#[tokio::test]
async fn rust_tasks_target_the_cargo_package_with_literal_argv() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - crates/core/**");
    write(
        tmp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/core\"]\n",
    );
    write(tmp.path(), "Cargo.lock", "version = 3\n");
    write(
        tmp.path(),
        "crates/core/Cargo.toml",
        "[package]\nname = \"core-name\"\nversion = \"0.1.0\"\n",
    );
    let loaded = load(tmp.path()).await;
    let core = &loaded.projects()[0];
    assert_eq!(core.name, "core-name");
    let mut tasks: Vec<&str> = core.tasks.keys().map(String::as_str).collect();
    tasks.sort();
    assert_eq!(
        tasks,
        vec!["@omni/rust::build", "@omni/rust::check", "@omni/rust::test"]
    );
    let build = &core.tasks["@omni/rust::build"];
    let Some(omni_command_config::CommandConfig::Operands(argv)) = &build.exec
    else {
        panic!("literal argv");
    };
    assert_eq!(
        argv,
        &vec![
            omni_command_config::CommandOperand::Literal("cargo".into()),
            omni_command_config::CommandOperand::Literal("build".into()),
            omni_command_config::CommandOperand::Literal(
                "--manifest-path".into()
            ),
            omni_command_config::CommandOperand::Literal("Cargo.toml".into()),
            omni_command_config::CommandOperand::Literal("--package".into()),
            omni_command_config::CommandOperand::Literal("core-name".into()),
        ]
    );
    let cache = loaded
        .get_cache_info("core-name", "@omni/rust::build")
        .expect("cache info");
    assert!(!cache.cache_enabled);
    assert!(
        cache
            .key_input_files
            .include
            .iter()
            .any(|path| { path.to_string() == "@project/Cargo.toml" })
    );
}

#[tokio::test]
async fn cargo_dependency_categories_workspace_inheritance_and_edges() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - crates/*");
    write(
        tmp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\"]\n\n[workspace.dependencies]\nworkspace-lib = { path = \"crates/workspace-lib\" }\n",
    );
    write(tmp.path(), "Cargo.lock", "version = 3\n");
    write(
        tmp.path(),
        "crates/app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nlib = { path = \"../lib\" }\noptional-lib = { path = \"../optional-lib\", optional = true }\nworkspace-lib = { workspace = true }\nserde = \"1\"\n\n[build-dependencies]\nbuild-lib = { path = \"../build-lib\" }\n\n[dev-dependencies]\ndev-lib = { path = \"../dev-lib\" }\n",
    );
    for (dir, name) in [
        ("lib", "lib"),
        ("optional-lib", "optional-lib"),
        ("workspace-lib", "workspace-lib"),
        ("build-lib", "build-lib"),
        ("dev-lib", "dev-lib"),
    ] {
        write(
            tmp.path(),
            &format!("crates/{dir}/Cargo.toml"),
            &format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n"),
        );
    }
    let loaded = load(tmp.path()).await;
    let app = loaded
        .projects()
        .iter()
        .find(|project| project.name == "app")
        .expect("app");
    assert_eq!(
        app.dependencies,
        vec![
            "build-lib".to_owned(),
            "lib".to_owned(),
            "optional-lib".to_owned(),
            "workspace-lib".to_owned(),
        ],
        "normal/build/optional edges, dev-only omitted, external not an edge"
    );
    let claims = &loaded.retained_discovery().expect("runtime").claims;
    let resolution = |name: &str| {
        claims.iter().find_map(|stored| match &stored.claim {
            Claim::PackageDependency {
                dependency_name,
                resolution,
                ..
            } if dependency_name == name => Some(match resolution {
                omni_plugin::DependencyResolution::Workspace { .. } => {
                    "workspace"
                }
                omni_plugin::DependencyResolution::External {} => "external",
                omni_plugin::DependencyResolution::Unresolved { .. } => {
                    "unresolved"
                }
            }),
            _ => None,
        })
    };
    assert_eq!(resolution("lib"), Some("workspace"));
    assert_eq!(resolution("build-lib"), Some("workspace"));
    assert_eq!(resolution("optional-lib"), Some("workspace"));
    assert_eq!(resolution("workspace-lib"), Some("workspace"));
    assert_eq!(resolution("dev-lib"), Some("workspace"));
    assert_eq!(resolution("serde"), Some("external"));
    let inherited = claims.iter().find_map(|stored| match &stored.claim {
        Claim::PackageDependency {
            dependency_name,
            requested:
                omni_plugin::RequestedDependency {
                    source: Some(source),
                    ..
                },
            ..
        } if dependency_name == "workspace-lib" => Some(source),
        _ => None,
    });
    assert!(matches!(
        inherited,
        Some(omni_plugin::SourceDescriptor::Path { base, path })
            if base.as_str() == "." && path.as_str() == "crates/workspace-lib"
    ));
    let diagnostics = loaded.discovery_diagnostics().expect("runtime");
    assert!(
        diagnostics
            .items
            .iter()
            .any(|item| item.code
                == "plugin_builtins_development_only_dependency"),
        "{diagnostics:?}"
    );
}

#[tokio::test]
async fn cargo_included_cycles_error_and_dev_cycles_are_allowed() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - crates/*");
    write(
        tmp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\"]\n",
    );
    write(tmp.path(), "Cargo.lock", "version = 3\n");
    write(
        tmp.path(),
        "crates/a/Cargo.toml",
        "[package]\nname = \"a\"\nversion = \"0.1.0\"\n\n[dependencies]\nb = { path = \"../b\" }\n",
    );
    write(
        tmp.path(),
        "crates/b/Cargo.toml",
        "[package]\nname = \"b\"\nversion = \"0.1.0\"\n\n[dependencies]\na = { path = \"../a\" }\n",
    );
    let loaded = load(tmp.path()).await;
    let error = loaded
        .get_project_graph()
        .expect_err("included normal cycle");
    assert!(
        format!("{error}").to_lowercase().contains("cycle"),
        "{error}"
    );

    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - crates/*");
    write(
        tmp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\"]\n",
    );
    write(tmp.path(), "Cargo.lock", "version = 3\n");
    write(
        tmp.path(),
        "crates/a/Cargo.toml",
        "[package]\nname = \"a\"\nversion = \"0.1.0\"\n\n[dev-dependencies]\nb = { path = \"../b\" }\n",
    );
    write(
        tmp.path(),
        "crates/b/Cargo.toml",
        "[package]\nname = \"b\"\nversion = \"0.1.0\"\n\n[dev-dependencies]\na = { path = \"../a\" }\n",
    );
    let loaded = load(tmp.path()).await;
    loaded
        .get_project_graph()
        .expect("dev-only cycle is not a project cycle");
}

#[tokio::test]
async fn cargo_partial_workspace_keeps_a_claim_and_notice() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - crates/app/**");
    write(
        tmp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\"]\n",
    );
    write(tmp.path(), "Cargo.lock", "version = 3\n");
    write(
        tmp.path(),
        "crates/app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nlib = { path = \"../lib\" }\n",
    );
    write(
        tmp.path(),
        "crates/lib/Cargo.toml",
        "[package]\nname = \"lib\"\nversion = \"0.1.0\"\n",
    );
    let loaded = load(tmp.path()).await;
    let app = loaded
        .projects()
        .iter()
        .find(|project| project.name == "app")
        .expect("app");
    assert!(app.dependencies.is_empty());
    let diagnostics = loaded.discovery_diagnostics().expect("runtime");
    assert!(
        diagnostics
            .items
            .iter()
            .any(|item| item.code == "plugin_builtins_partial_workspace"),
        "{diagnostics:?}"
    );
}

#[tokio::test]
async fn cargo_dev_dependency_change_selects_the_consumer() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - crates/*");
    write(
        tmp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\"]\n",
    );
    write(tmp.path(), "Cargo.lock", "version = 3\n");
    write(
        tmp.path(),
        "crates/app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dev-dependencies]\nlib = { path = \"../lib\" }\n",
    );
    write(
        tmp.path(),
        "crates/lib/Cargo.toml",
        "[package]\nname = \"lib\"\nversion = \"0.1.0\"\n",
    );
    let loaded = load(tmp.path()).await;
    let impacted = loaded
        .impacted_projects(&[std::path::PathBuf::from("crates/lib/Cargo.toml")])
        .unwrap()
        .expect("plugin evidence");
    assert!(impacted.contains("app"), "{impacted:?}");
}

#[tokio::test]
async fn cargo_transitive_dev_chain_and_shared_manifest_select() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - crates/*");
    write(
        tmp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\"]\n",
    );
    write(tmp.path(), "Cargo.lock", "version = 3\n");
    write(
        tmp.path(),
        "crates/a/Cargo.toml",
        "[package]\nname = \"a\"\nversion = \"0.1.0\"\n\n[dev-dependencies]\nb = { path = \"../b\" }\n",
    );
    write(
        tmp.path(),
        "crates/b/Cargo.toml",
        "[package]\nname = \"b\"\nversion = \"0.1.0\"\n\n[dev-dependencies]\nc = { path = \"../c\" }\n",
    );
    write(
        tmp.path(),
        "crates/c/Cargo.toml",
        "[package]\nname = \"c\"\nversion = \"0.1.0\"\n",
    );
    let loaded = load(tmp.path()).await;
    let impacted = loaded
        .impacted_projects(&[std::path::PathBuf::from("crates/c/Cargo.toml")])
        .unwrap()
        .expect("plugin evidence");
    assert!(impacted.contains("a"), "{impacted:?}");
    assert!(impacted.contains("b"), "{impacted:?}");
    let shared = loaded
        .impacted_projects(&[std::path::PathBuf::from("Cargo.toml")])
        .unwrap()
        .expect("plugin evidence");
    assert!(shared.contains("a"), "{shared:?}");
    assert!(shared.contains("c"), "{shared:?}");
}

#[tokio::test]
async fn cargo_nested_workspace_and_default_members_do_not_change_selection() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/inner/crates/*\n  - crates/*");
    write(
        tmp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"packages/*\", \"crates/*\"]\n",
    );
    write(tmp.path(), "Cargo.lock", "version = 3\n");
    write(
        tmp.path(),
        "packages/inner/Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\"]\n",
    );
    write(
        tmp.path(),
        "packages/inner/crates/pkg/Cargo.toml",
        "[package]\nname = \"inner-pkg\"\nversion = \"0.1.0\"\n",
    );
    write(
        tmp.path(),
        "crates/outer/Cargo.toml",
        "[package]\nname = \"outer\"\nversion = \"0.1.0\"\n",
    );
    let loaded = load(tmp.path()).await;
    let mut names: Vec<String> = loaded
        .projects()
        .iter()
        .map(|project| project.name.clone())
        .collect();
    names.sort();
    assert_eq!(names, vec!["inner-pkg", "outer"]);
    let claims = &loaded.retained_discovery().expect("runtime").claims;
    assert!(claims.iter().any(|stored| matches!(
        &stored.claim,
        Claim::WorkspaceMembership { workspace_root, member_root, .. }
            if workspace_root.as_str() == "packages/inner"
                && member_root.as_str() == "packages/inner/crates/pkg"
    )));
}

#[tokio::test]
async fn cargo_discovery_never_runs_build_scripts_or_toolchains() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - crates/core/**");
    write(
        tmp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/core\"]\n",
    );
    write(tmp.path(), "Cargo.lock", "version = 3\n");
    write(
        tmp.path(),
        "crates/core/Cargo.toml",
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\n",
    );
    write(
        tmp.path(),
        "crates/core/build.rs",
        "fn main() { std::fs::write(\"sentinel.txt\", \"x\").unwrap(); }\n",
    );
    let loaded = load(tmp.path()).await;
    let mut tasks: Vec<&str> = loaded.projects()[0]
        .tasks
        .keys()
        .map(String::as_str)
        .collect();
    tasks.sort();
    assert_eq!(
        tasks,
        vec!["@omni/rust::build", "@omni/rust::check", "@omni/rust::test"]
    );
    assert!(
        !tmp.path().join("crates/core/sentinel.txt").exists(),
        "discovery must not run build scripts"
    );
}
