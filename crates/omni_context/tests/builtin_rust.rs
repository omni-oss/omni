// Contained tracked inputs are Unsupported on macOS, so the builtin adapters
// cannot run there yet; the shared discovery tests cover that fallback.
#![cfg(all(feature = "plugin-native-builtins", not(target_os = "macos")))]

//! RFC 0024 P11: the Rust adapter (`@omni/rust`, package system `cargo`).

use std::path::Path;

use omni_context::Context;
use omni_execution_plan::TaskSelector;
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

#[tokio::test]
async fn cg02_a_normal_and_dev_pair_keeps_the_edge_and_suppresses_the_dev_notice()
 {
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
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nlib = { path = \"../lib\" }\n\n[dev-dependencies]\nlib = { path = \"../lib\" }\n",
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
    assert_eq!(app.dependencies, vec!["lib".to_owned()]);
    let diagnostics = loaded.discovery_diagnostics().expect("runtime");
    assert!(
        !diagnostics
            .items
            .iter()
            .any(|item| item.code
                == "plugin_builtins_development_only_dependency"),
        "a normal declaration suppresses the dev-only notice: {diagnostics:?}"
    );
}

#[tokio::test]
async fn cg01_cg03_implicit_path_member_claims_are_published() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - crates/app/**");
    write(
        tmp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/app\"]\n\n[workspace.dependencies]\nlib = { path = \"crates/lib\" }\n",
    );
    write(tmp.path(), "Cargo.lock", "version = 3\n");
    write(
        tmp.path(),
        "crates/app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nlib = { workspace = true }\n",
    );
    write(
        tmp.path(),
        "crates/lib/Cargo.toml",
        "[package]\nname = \"lib\"\nversion = \"0.1.0\"\n",
    );
    let loaded = load(tmp.path()).await;
    let claims = &loaded.retained_discovery().expect("runtime").claims;
    assert!(claims.iter().any(|stored| matches!(
        &stored.claim,
        Claim::WorkspaceMembership { workspace_root, member_root, .. }
            if workspace_root.as_str() == "." && member_root.as_str() == "crates/lib"
    )));
}

#[tokio::test]
async fn cg09_target_specific_and_renamed_dependencies_are_claims() {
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
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[target.'cfg(unix)'.dependencies]\nrenamed = { package = \"winlib\", path = \"../winlib\" }\n",
    );
    write(
        tmp.path(),
        "crates/winlib/Cargo.toml",
        "[package]\nname = \"winlib\"\nversion = \"0.1.0\"\n",
    );
    let loaded = load(tmp.path()).await;
    let app = loaded
        .projects()
        .iter()
        .find(|project| project.name == "app")
        .expect("app");
    assert_eq!(app.dependencies, vec!["winlib".to_owned()]);
    let claims = &loaded.retained_discovery().expect("runtime").claims;
    assert!(claims.iter().any(|stored| matches!(
        &stored.claim,
        Claim::PackageDependency {
            dependency_name,
            requested: omni_plugin::RequestedDependency { package_name: Some(package), .. },
            ..
        } if dependency_name == "renamed" && package == "winlib"
    )));
}

#[tokio::test]
async fn cg10_unresolved_inheritance_and_toolchain_do_not_change_tasks() {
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
        "rust-toolchain.toml",
        "[toolchain]\nchannel = \"stable\"\ncomponents = [\"clippy\"]\n",
    );
    write(
        tmp.path(),
        "crates/core/Cargo.toml",
        "[package]\nname = \"core\"\nversion = \"0.1.0\"\n\n[dependencies]\ninherited = { workspace = true }\n",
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
    let claims = &loaded.retained_discovery().expect("runtime").claims;
    assert!(claims.iter().any(|stored| matches!(
        &stored.claim,
        Claim::PackageDependency {
            dependency_name,
            resolution: omni_plugin::DependencyResolution::Unresolved { .. },
            ..
        } if dependency_name == "inherited"
    )));
}

#[tokio::test]
async fn p11_task_narrowing_and_workspace_cache_inputs() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "workspace.omni.yaml",
        "projects:\n  - crates/core/**\nplugins:\n  - source: builtin\n    name: \"@omni/rust\"\n    modules:\n      project_discovery:\n        options:\n          tasks:\n            append: [check]\n",
    );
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
    let loaded = load(tmp.path()).await;
    let core = &loaded.projects()[0];
    assert_eq!(
        core.tasks.keys().map(String::as_str).collect::<Vec<_>>(),
        vec!["@omni/rust::check"]
    );
    let cache = loaded
        .get_cache_info("core", "@omni/rust::check")
        .expect("cache info");
    let includes: Vec<String> = cache
        .key_input_files
        .include
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(includes.iter().any(|path| path == "@project/Cargo.toml"));
    assert!(includes.iter().any(|path| path == "@workspace/Cargo.toml"));
    assert!(includes.iter().any(|path| path == "@workspace/Cargo.lock"));
    assert!(!cache.cache_enabled);
}

#[tokio::test]
async fn p11_notice_budget_spans_multiple_roots() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - crates/*");
    write(
        tmp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\"]\n",
    );
    write(tmp.path(), "Cargo.lock", "version = 3\n");
    for package in 0..5 {
        let mut dev = String::new();
        for dep in 0..20 {
            dev.push_str(&format!(
                "missing-{package}-{dep} = {{ path = \"../missing-{package}-{dep}\" }}\n"
            ));
        }
        write(
            tmp.path(),
            &format!("crates/pkg-{package}/Cargo.toml"),
            &format!(
                "[package]\nname = \"pkg-{package}\"\nversion = \"0.1.0\"\n\n[dev-dependencies]\n{dev}"
            ),
        );
    }
    let loaded = load(tmp.path()).await;
    let diagnostics = loaded.discovery_diagnostics().expect("runtime");
    let unresolved = diagnostics
        .items
        .iter()
        .filter(|item| item.code == "plugin_builtins_unresolved_dependency")
        .count();
    assert!(unresolved < 100, "the budget must truncate: {unresolved}");
    assert!(
        diagnostics
            .items
            .iter()
            .any(|item| item.code == "plugin_builtins_notices_truncated"),
        "a truncation summary replaces the omitted notices: {diagnostics:?}"
    );
}

#[tokio::test]
async fn a_sibling_prefix_target_is_not_a_workspace_member() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(
        tmp.path(),
        "  - crates/appws/child/**\n  - crates/appws2/lib/**",
    );
    write(
        tmp.path(),
        "crates/appws/Cargo.toml",
        "[workspace]\nmembers = [\"child\"]\n",
    );
    write(
        tmp.path(),
        "crates/appws/child/Cargo.toml",
        "[package]\nname = \"appws-child\"\nversion = \"0.1.0\"\n\n[dependencies]\nappws2-lib = { path = \"../../appws2/lib\" }\n",
    );
    write(
        tmp.path(),
        "crates/appws2/lib/Cargo.toml",
        "[package]\nname = \"appws2-lib\"\nversion = \"0.1.0\"\n",
    );
    let loaded = load(tmp.path()).await;
    let claims = &loaded.retained_discovery().expect("runtime").claims;
    assert!(
        !claims.iter().any(|stored| matches!(
            &stored.claim,
            Claim::WorkspaceMembership { workspace_root, member_root, .. }
                if workspace_root.as_str() == "crates/appws"
                    && member_root.as_str() == "crates/appws2/lib"
        )),
        "`crates/appws2` is not below `crates/appws` at a segment boundary"
    );
    assert!(claims.iter().any(|stored| matches!(
        &stored.claim,
        Claim::PackageDependency {
            dependency_name,
            resolution: omni_plugin::DependencyResolution::Workspace { project_root },
            ..
        } if dependency_name == "appws2-lib"
            && project_root.as_str() == "crates/appws2/lib"
    )));
}

#[tokio::test]
async fn a_virtual_workspace_path_target_is_unresolved() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - crates/app/**\n  - crates/inner/**");
    write(
        tmp.path(),
        "crates/app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nhelper = { path = \"../inner\" }\n",
    );
    write(
        tmp.path(),
        "crates/inner/Cargo.toml",
        "[workspace]\nmembers = []\n",
    );
    let loaded = load(tmp.path()).await;
    let claims = &loaded.retained_discovery().expect("runtime").claims;
    assert!(!claims.iter().any(|stored| matches!(
        &stored.claim,
        Claim::WorkspaceMembership { member_root, .. }
            if member_root.as_str() == "crates/inner"
    )));
    assert!(claims.iter().any(|stored| matches!(
        &stored.claim,
        Claim::PackageDependency {
            dependency_name,
            resolution: omni_plugin::DependencyResolution::Unresolved { reason: Some(reason) },
            ..
        } if dependency_name == "helper" && reason.contains("not a Cargo package")
    )));
    let app = loaded
        .projects()
        .iter()
        .find(|project| project.name == "app")
        .expect("app");
    assert!(app.dependencies.is_empty());
}

#[tokio::test]
async fn an_excluded_path_target_keeps_the_edge_without_a_membership_claim() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - crates/*");
    write(
        tmp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\"]\nexclude = [\"crates/lib\"]\n",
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
    let claims = &loaded.retained_discovery().expect("runtime").claims;
    assert!(
        !claims.iter().any(|stored| matches!(
            &stored.claim,
            Claim::WorkspaceMembership { member_root, .. }
                if member_root.as_str() == "crates/lib"
        )),
        "an excluded path target is not a member"
    );
    let app = loaded
        .projects()
        .iter()
        .find(|project| project.name == "app")
        .expect("app");
    assert_eq!(app.dependencies, vec!["lib".to_owned()]);
}

#[tokio::test]
async fn an_implicit_member_is_confirmed_from_a_member_manifest() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - crates/lib/**");
    write(
        tmp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/app\"]\n",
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
    let claims = &loaded.retained_discovery().expect("runtime").claims;
    assert!(claims.iter().any(|stored| matches!(
        &stored.claim,
        Claim::WorkspaceMembership { workspace_root, member_root, .. }
            if workspace_root.as_str() == "." && member_root.as_str() == "crates/lib"
    )));
}

#[tokio::test]
async fn cg02_different_version_normal_and_dev_declarations_keep_the_edge() {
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
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nlib = { path = \"../lib\", version = \"0.1\" }\n\n[dev-dependencies]\nlib = { path = \"../lib\", version = \"0.1.0\" }\n",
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
    assert_eq!(app.dependencies, vec!["lib".to_owned()]);
    let diagnostics = loaded.discovery_diagnostics().expect("runtime");
    assert!(
        !diagnostics
            .items
            .iter()
            .any(|item| item.code
                == "plugin_builtins_development_only_dependency"),
        "{diagnostics:?}"
    );
}

#[tokio::test]
async fn a_path_dependency_leaving_the_workspace_root_is_not_a_member() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - crates/**\n  - other/**");
    write(
        tmp.path(),
        "crates/Cargo.toml",
        "[workspace]\nmembers = [\"app\"]\n",
    );
    write(
        tmp.path(),
        "crates/app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nother = { path = \"../../other\" }\n",
    );
    write(
        tmp.path(),
        "other/Cargo.toml",
        "[package]\nname = \"other\"\nversion = \"0.1.0\"\n",
    );
    let loaded = load(tmp.path()).await;
    let claims = &loaded.retained_discovery().expect("runtime").claims;
    assert!(
        !claims.iter().any(|stored| matches!(
            &stored.claim,
            Claim::WorkspaceMembership { workspace_root, member_root, .. }
                if workspace_root.as_str() == "crates"
                    && member_root.as_str() == "other"
        )),
        "`other` is outside the `crates` workspace root"
    );
    let impacted = loaded
        .impacted_projects(&[std::path::PathBuf::from("crates/Cargo.toml")])
        .unwrap()
        .expect("plugin evidence");
    assert!(!impacted.contains("other"), "{impacted:?}");
    let app = loaded
        .projects()
        .iter()
        .find(|project| project.name == "app")
        .expect("app");
    assert_eq!(app.dependencies, vec!["other".to_owned()]);
}

#[tokio::test]
async fn an_unused_workspace_dependency_does_not_enroll_a_member() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - crates/app/**\n  - crates/lib/**");
    write(
        tmp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/app\"]\n\n[workspace.dependencies]\nlib = { path = \"crates/lib\" }\n",
    );
    write(tmp.path(), "Cargo.lock", "version = 3\n");
    write(
        tmp.path(),
        "crates/app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
    );
    write(
        tmp.path(),
        "crates/lib/Cargo.toml",
        "[package]\nname = \"lib\"\nversion = \"0.1.0\"\n",
    );
    let loaded = load(tmp.path()).await;
    let claims = &loaded.retained_discovery().expect("runtime").claims;
    assert!(
        !claims.iter().any(|stored| matches!(
            &stored.claim,
            Claim::WorkspaceMembership { member_root, .. }
                if member_root.as_str() == "crates/lib"
        )),
        "an unused workspace dependency is not a member"
    );
}

#[tokio::test]
async fn an_inherited_workspace_dependency_enrolls_its_path_target() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - crates/app/**\n  - crates/lib/**");
    write(
        tmp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/app\"]\n\n[workspace.dependencies]\nlib = { path = \"crates/lib\" }\n",
    );
    write(tmp.path(), "Cargo.lock", "version = 3\n");
    write(
        tmp.path(),
        "crates/app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nlib = { workspace = true }\n",
    );
    write(
        tmp.path(),
        "crates/lib/Cargo.toml",
        "[package]\nname = \"lib\"\nversion = \"0.1.0\"\n",
    );
    let loaded = load(tmp.path()).await;
    let claims = &loaded.retained_discovery().expect("runtime").claims;
    assert!(claims.iter().any(|stored| matches!(
        &stored.claim,
        Claim::WorkspaceMembership { workspace_root, member_root, .. }
            if workspace_root.as_str() == "." && member_root.as_str() == "crates/lib"
    )));
}

#[tokio::test]
async fn a_path_dependency_above_the_project_root_is_unresolved() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - crates/app/**");
    write(
        tmp.path(),
        "crates/app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\noutside = { path = \"../../../outside\" }\n",
    );
    let loaded = load(tmp.path()).await;
    let root = loaded
        .projects()
        .iter()
        .find(|project| project.name == "app")
        .expect("app");
    assert!(root.dependencies.is_empty());
    let claims = &loaded.retained_discovery().expect("runtime").claims;
    assert!(claims.iter().any(|stored| matches!(
        &stored.claim,
        Claim::PackageDependency {
            dependency_name,
            resolution: omni_plugin::DependencyResolution::Unresolved { reason: Some(reason) },
            ..
        } if dependency_name == "outside" && reason.contains("escapes")
    )));
    assert!(!claims.iter().any(|stored| matches!(
        &stored.claim,
        Claim::WorkspaceMembership { member_root, .. }
            if member_root.as_str() == "outside"
    )));
}

#[tokio::test]
async fn an_ownerless_glob_member_keeps_ancestor_workspace_cache_inputs() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - apps/**");
    write(
        tmp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"apps/app\"]\n",
    );
    write(tmp.path(), "Cargo.lock", "version = 3\n");
    write(
        tmp.path(),
        "apps/app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nlib = { path = \"../lib\" }\n",
    );
    write(
        tmp.path(),
        "apps/lib/Cargo.toml",
        "[package]\nname = \"lib\"\nversion = \"0.1.0\"\n",
    );
    let loaded = load(tmp.path()).await;
    let lib = loaded
        .projects()
        .iter()
        .find(|project| project.name == "lib")
        .expect("lib");
    assert!(lib.dependencies.is_empty());
    let cache = loaded
        .get_cache_info("lib", "@omni/rust::build")
        .expect("lib cache info");
    let include: Vec<String> = cache
        .key_input_files
        .include
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(include.iter().any(|path| path == "@workspace/Cargo.toml"));
    assert!(include.iter().any(|path| path == "@workspace/Cargo.lock"));
}

#[tokio::test]
async fn an_excluded_literal_member_does_not_enroll_its_path_targets() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - crates/*");
    write(
        tmp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/legacy\"]\nexclude = [\"crates/legacy\"]\n",
    );
    write(tmp.path(), "Cargo.lock", "version = 3\n");
    write(
        tmp.path(),
        "crates/legacy/Cargo.toml",
        "[package]\nname = \"legacy\"\nversion = \"0.1.0\"\n\n[dependencies]\nhelper = { path = \"../helper\" }\n",
    );
    write(
        tmp.path(),
        "crates/helper/Cargo.toml",
        "[package]\nname = \"helper\"\nversion = \"0.1.0\"\n",
    );
    let loaded = load(tmp.path()).await;
    let claims = &loaded.retained_discovery().expect("runtime").claims;
    assert!(
        !claims.iter().any(|stored| matches!(
            &stored.claim,
            Claim::WorkspaceMembership { member_root, .. }
                if member_root.as_str() == "crates/helper"
        )),
        "an excluded literal member cannot enroll its path targets"
    );
}

#[tokio::test]
async fn an_ownerless_glob_target_keeps_ancestor_workspace_cache_inputs() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - apps/**\n  - packages/**");
    write(
        tmp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"apps/*\"]\n",
    );
    write(tmp.path(), "Cargo.lock", "version = 3\n");
    write(
        tmp.path(),
        "apps/app/Cargo.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nlib = { path = \"../../packages/lib\" }\n",
    );
    write(
        tmp.path(),
        "packages/lib/Cargo.toml",
        "[package]\nname = \"lib\"\nversion = \"0.1.0\"\n",
    );
    let loaded = load(tmp.path()).await;
    let lib = loaded
        .projects()
        .iter()
        .find(|project| project.name == "lib")
        .expect("lib");
    assert!(lib.dependencies.is_empty());
    let cache = loaded
        .get_cache_info("lib", "@omni/rust::build")
        .expect("lib cache info");
    let include: Vec<String> = cache
        .key_input_files
        .include
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(include.iter().any(|path| path == "@workspace/Cargo.toml"));
    assert!(include.iter().any(|path| path == "@workspace/Cargo.lock"));
}

#[tokio::test]
async fn literal_workspace_names_invalidate_member_tasks() {
    for owner in ["ws", "ws[dev]", "ws["] {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "workspace.omni.yaml",
            "projects:\n  - \"**\"\nplugins:\n  - source: builtin\n    name: \"@omni/rust\"\n    modules:\n      project_discovery:\n        apply:\n          - ./configs/apply.omni.yaml\n",
        );
        write(
            tmp.path(),
            "configs/apply.omni.yaml",
            "tasks:\n  build:\n    cache:\n      enabled: true\n      key:\n        defaults: false\n",
        );
        write(
            tmp.path(),
            &format!("{owner}/Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n",
        );
        write(tmp.path(), &format!("{owner}/Cargo.lock"), "version = 3\n");
        write(
            tmp.path(),
            &format!("{owner}/crates/app/Cargo.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n",
        );
        let loaded = load(tmp.path()).await;
        let cache = loaded
            .get_cache_info("app", "@omni/rust::build")
            .expect("cache info");
        assert!(cache.cache_enabled, "owner {owner}");
        assert!(!cache.key_defaults, "owner {owner}");
        let selector = [TaskSelector::exact("@omni/rust::build")];
        let before = loaded
            .get_project_hash_string("app", &selector)
            .await
            .unwrap();

        write(
            tmp.path(),
            &format!("{owner}/Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n# changed\n",
        );
        let reloaded = load(tmp.path()).await;
        let after_manifest = reloaded
            .get_project_hash_string("app", &selector)
            .await
            .unwrap();
        assert_ne!(before, after_manifest, "manifest edit, owner {owner}");

        write(
            tmp.path(),
            &format!("{owner}/Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n",
        );
        write(
            tmp.path(),
            &format!("{owner}/Cargo.lock"),
            "version = 3\n# changed\n",
        );
        let reloaded = load(tmp.path()).await;
        let after_lock = reloaded
            .get_project_hash_string("app", &selector)
            .await
            .unwrap();
        assert_ne!(before, after_lock, "lock edit, owner {owner}");

        write(tmp.path(), &format!("{owner}/Cargo.lock"), "version = 3\n");
        write(
            tmp.path(),
            &format!("{owner}/crates/app/Cargo.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n# changed\n",
        );
        let reloaded = load(tmp.path()).await;
        let after_member = reloaded
            .get_project_hash_string("app", &selector)
            .await
            .unwrap();
        assert_ne!(before, after_member, "member manifest edit, owner {owner}");
    }
}

#[tokio::test]
async fn an_excluded_package_uses_its_own_lockfile_and_keeps_ancestor_inputs() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "workspace.omni.yaml",
        "projects:\n  - tools/tool/**\nplugins:\n  - source: builtin\n    name: \"@omni/rust\"\n    modules:\n      project_discovery:\n        apply:\n          - ./configs/apply.omni.yaml\n",
    );
    write(
        tmp.path(),
        "configs/apply.omni.yaml",
        "tasks:\n  build:\n    cache:\n      enabled: true\n      key:\n        defaults: false\n",
    );
    write(
        tmp.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"apps/*\"]\nexclude = [\"tools/tool\"]\n",
    );
    write(tmp.path(), "Cargo.lock", "version = 2\n");
    write(
        tmp.path(),
        "tools/tool/Cargo.toml",
        "[package]\nname = \"tool\"\nversion = \"0.1.0\"\n",
    );
    write(tmp.path(), "tools/tool/Cargo.lock", "version = 4\n");
    let loaded = load(tmp.path()).await;
    let cache = loaded
        .get_cache_info("tool", "@omni/rust::build")
        .expect("cache info");
    let include: Vec<String> = cache
        .key_input_files
        .include
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(include.iter().any(|path| path == "@project/Cargo.lock"));
    assert!(include.iter().any(|path| path == "@workspace/Cargo.toml"));
    assert!(include.iter().any(|path| path == "@workspace/Cargo.lock"));
    let selector = [TaskSelector::exact("@omni/rust::build")];
    let before = loaded
        .get_project_hash_string("tool", &selector)
        .await
        .unwrap();
    write(
        tmp.path(),
        "tools/tool/Cargo.lock",
        "version = 4\n# changed\n",
    );
    let reloaded = load(tmp.path()).await;
    let after = reloaded
        .get_project_hash_string("tool", &selector)
        .await
        .unwrap();
    assert_ne!(before, after, "the package lockfile stays a key input");
}
