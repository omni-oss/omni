// Contained tracked inputs are Unsupported on macOS, so the builtin adapters
// cannot run there yet; the shared discovery tests cover that fallback.
#![cfg(all(feature = "plugin-native-builtins", not(target_os = "macos")))]

//! RFC 0024 P10.2: JS ownership, naming and membership through the real
//! builtin registration.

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
            "projects:\n{projects}\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n"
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
async fn declared_names_and_workspace_membership() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/*");
    write(
        tmp.path(),
        "package.json",
        r#"{"name":"root","workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
    );
    write(
        tmp.path(),
        "packages/app/package.json",
        r#"{"name":"@acme/app"}"#,
    );
    write(
        tmp.path(),
        "packages/lib/package.json",
        r#"{"name":"@acme/lib"}"#,
    );
    let loaded = load(tmp.path()).await;
    let mut names: Vec<String> = loaded
        .projects()
        .iter()
        .map(|project| project.name.clone())
        .collect();
    names.sort();
    assert_eq!(names, vec!["@acme/app", "@acme/lib"]);

    let claims = &loaded.retained_discovery().expect("builtin runtime").claims;
    let members: Vec<&str> = claims
        .iter()
        .filter_map(|stored| match &stored.claim {
            Claim::WorkspaceMembership {
                workspace_root,
                member_root,
                ..
            } if workspace_root.as_str() == "." => Some(member_root.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(members, vec!["packages/app", "packages/lib"]);
}

#[tokio::test]
async fn an_unnamed_package_uses_its_workspace_relative_path() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/*");
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"]}"#,
    );
    write(tmp.path(), "packages/app/package.json", "{}");
    let loaded = load(tmp.path()).await;
    assert_eq!(loaded.projects()[0].name, "packages/app");
    let claims = &loaded.retained_discovery().expect("builtin runtime").claims;
    assert!(
        !claims.iter().any(|stored| matches!(
            &stored.claim,
            Claim::PackageIdentity { .. }
        )),
        "the fallback must not fabricate a package identity"
    );
}

#[tokio::test]
async fn a_nested_workspace_uses_its_own_membership() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/inner/member/**");
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"]}"#,
    );
    write(
        tmp.path(),
        "packages/inner/package.json",
        r#"{"workspaces":["*"]}"#,
    );
    write(
        tmp.path(),
        "packages/inner/member/package.json",
        r#"{"name":"inner-member"}"#,
    );
    let loaded = load(tmp.path()).await;
    assert_eq!(loaded.projects()[0].name, "inner-member");
    let claims = &loaded.retained_discovery().expect("builtin runtime").claims;
    let membership = claims.iter().find_map(|stored| match &stored.claim {
        Claim::WorkspaceMembership {
            workspace_root,
            member_root,
            ..
        } => Some((workspace_root.as_str(), member_root.as_str())),
        _ => None,
    });
    assert_eq!(
        membership,
        Some(("packages/inner", "packages/inner/member")),
        "the nested owner wins, not the outer workspace"
    );
}

#[tokio::test]
async fn pnpm_workspace_declarations_and_object_workspaces_are_recognized() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/*");
    write(
        tmp.path(),
        "pnpm-workspace.yaml",
        "packages:\n  - packages/*\n",
    );
    write(tmp.path(), "packages/app/package.json", r#"{"name":"app"}"#);
    let loaded = load(tmp.path()).await;
    assert_eq!(loaded.projects()[0].name, "app");
    let claims = &loaded.retained_discovery().expect("builtin runtime").claims;
    assert!(claims.iter().any(|stored| matches!(
        &stored.claim,
        Claim::WorkspaceMembership { workspace_root, member_root, .. }
            if workspace_root.as_str() == "." && member_root.as_str() == "packages/app"
    )));

    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/*");
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":{"packages":["packages/*"]}}"#,
    );
    write(tmp.path(), "packages/app/package.json", r#"{"name":"app"}"#);
    let loaded = load(tmp.path()).await;
    assert_eq!(loaded.projects()[0].name, "app");
}

#[tokio::test]
async fn star_patterns_do_not_cross_directory_separators() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/group/app/**");
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"]}"#,
    );
    write(
        tmp.path(),
        "packages/group/app/package.json",
        r#"{"name":"nested"}"#,
    );
    let loaded = load(tmp.path()).await;
    assert_eq!(loaded.projects()[0].name, "nested");
    let claims = &loaded.retained_discovery().expect("builtin runtime").claims;
    assert!(
        !claims.iter().any(|stored| matches!(
            &stored.claim,
            Claim::WorkspaceMembership { .. }
        )),
        "packages/* must not own packages/group/app"
    );
}

#[tokio::test]
async fn pnpm_and_package_json_lists_are_both_checked() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/*");
    write(tmp.path(), "package.json", r#"{"workspaces":["other/*"]}"#);
    write(
        tmp.path(),
        "pnpm-workspace.yaml",
        "catalog: {}\npackages:\n  - packages/*\n",
    );
    write(tmp.path(), "packages/app/package.json", r#"{"name":"app"}"#);
    let loaded = load(tmp.path()).await;
    let claims = &loaded.retained_discovery().expect("builtin runtime").claims;
    assert!(claims.iter().any(|stored| matches!(
        &stored.claim,
        Claim::WorkspaceMembership { workspace_root, member_root, .. }
            if workspace_root.as_str() == "." && member_root.as_str() == "packages/app"
    )));
}

#[tokio::test]
async fn pnpm_negation_excludes_a_member() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/*");
    write(
        tmp.path(),
        "pnpm-workspace.yaml",
        "packages:\n  - packages/*\n  - \"!packages/legacy\"\n",
    );
    write(tmp.path(), "packages/app/package.json", r#"{"name":"app"}"#);
    write(
        tmp.path(),
        "packages/legacy/package.json",
        r#"{"name":"legacy"}"#,
    );
    let loaded = load(tmp.path()).await;
    let claims = &loaded.retained_discovery().expect("builtin runtime").claims;
    let members: Vec<&str> = claims
        .iter()
        .filter_map(|stored| match &stored.claim {
            Claim::WorkspaceMembership { member_root, .. } => {
                Some(member_root.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(members, vec!["packages/app"]);
}

#[tokio::test]
async fn a_non_string_declared_name_is_fatal() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/*");
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"]}"#,
    );
    write(tmp.path(), "packages/app/package.json", r#"{"name":42}"#);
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
    .expect_err("non-string name fails the root");
    assert!(format!("{error}").contains("must be a string"), "{error}");
}

#[tokio::test]
async fn identity_and_dependency_claims_carry_resolution_evidence() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/*");
    write(
        tmp.path(),
        "package.json",
        r#"{"name":"root","workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
    );
    write(
        tmp.path(),
        "pnpm-lock.yaml",
        "lockfileVersion: '9.0'\nimporters:\n  packages/app:\n    dependencies:\n      '@acme/lib': {version: link:../lib}\n      git-dep: {version: link:../lib}\n      lodash: {version: 4.17.21}\n  packages/lib: {}\npackages:\n  lodash@4.17.21:\n    resolution: {integrity: sha512-x}\n",
    );
    write(
        tmp.path(),
        "packages/app/package.json",
        r#"{"name":"@acme/app","version":"1.2.3","dependencies":{"@acme/lib":"^1.0.0","lodash":"^4.0.0","missing":"^1.0.0","git-dep":"git+https://example/repo.git"}}"#,
    );
    write(
        tmp.path(),
        "packages/lib/package.json",
        r#"{"name":"@acme/lib"}"#,
    );
    let loaded = load(tmp.path()).await;
    let claims = &loaded.retained_discovery().expect("builtin runtime").claims;
    let app = omni_plugin::ProjectRootId::try_from("packages/app".to_owned())
        .unwrap();
    let identity = claims.iter().find_map(|stored| match &stored.claim {
        Claim::PackageIdentity {
            name,
            project_root,
            version,
            ..
        } if project_root.as_str() == app.as_str() => {
            Some((name.as_str(), version.as_deref()))
        }
        _ => None,
    });
    assert_eq!(identity, Some(("@acme/app", Some("1.2.3"))));

    let resolutions: Vec<(&str, &str)> = claims
        .iter()
        .filter_map(|stored| match &stored.claim {
            Claim::PackageDependency {
                source_root,
                dependency_name,
                resolution,
                ..
            } if source_root.as_str() == app.as_str() => Some((
                dependency_name.as_str(),
                match resolution {
                    omni_plugin::DependencyResolution::Workspace { .. } => {
                        "workspace"
                    }
                    omni_plugin::DependencyResolution::External {} => {
                        "external"
                    }
                    omni_plugin::DependencyResolution::Unresolved {
                        ..
                    } => "unresolved",
                },
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        resolutions,
        vec![
            ("@acme/lib", "workspace"),
            ("git-dep", "unresolved"),
            ("lodash", "external"),
            ("missing", "unresolved"),
        ]
    );
    let app_project = loaded
        .projects()
        .iter()
        .find(|project| project.name == "@acme/app")
        .expect("app project");
    assert_eq!(
        app_project.dependencies,
        vec!["@acme/lib".to_owned()],
        "the workspace claim becomes a final-name project edge"
    );
    let diagnostics = loaded.discovery_diagnostics().expect("runtime");
    assert!(
        diagnostics
            .items
            .iter()
            .any(|item| item.code == "plugin_builtins_unresolved_dependency"),
        "{diagnostics:?}"
    );
}

#[tokio::test]
async fn an_excluded_local_dependency_keeps_a_claim_and_a_partial_notice() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/app/**");
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
    );
    write(
        tmp.path(),
        "pnpm-lock.yaml",
        "lockfileVersion: '9.0'
importers:
  packages/app:
    dependencies:
      '@acme/lib': {version: link:../lib}
",
    );
    write(
        tmp.path(),
        "packages/app/package.json",
        r#"{"name":"@acme/app","dependencies":{"@acme/lib":"^1.0.0"}}"#,
    );
    write(
        tmp.path(),
        "packages/lib/package.json",
        r#"{"name":"@acme/lib"}"#,
    );
    let loaded = load(tmp.path()).await;
    assert!(loaded.projects()[0].dependencies.is_empty());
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
async fn infer_project_edges_false_publishes_claims_without_edges() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "workspace.omni.yaml",
        "projects:\n  - packages/*\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    modules:\n      project_discovery:\n        options:\n          infer_project_edges: false\n",
    );
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
    );
    write(
        tmp.path(),
        "pnpm-lock.yaml",
        "lockfileVersion: '9.0'\nimporters:\n  packages/app:\n    dependencies:\n      '@acme/lib': {version: link:../lib}\n",
    );
    write(
        tmp.path(),
        "packages/app/package.json",
        r#"{"name":"@acme/app","dependencies":{"@acme/lib":"^1.0.0"}}"#,
    );
    write(
        tmp.path(),
        "packages/lib/package.json",
        r#"{"name":"@acme/lib"}"#,
    );
    let loaded = load(tmp.path()).await;
    let app = loaded
        .projects()
        .iter()
        .find(|project| project.name == "@acme/app")
        .expect("app");
    assert!(app.dependencies.is_empty());
    let claims = &loaded.retained_discovery().expect("runtime").claims;
    assert!(claims.iter().any(|stored| matches!(
        &stored.claim,
        Claim::PackageDependency { dependency_name, resolution: omni_plugin::DependencyResolution::Workspace { .. }, .. }
            if dependency_name == "@acme/lib"
    )));
}

#[tokio::test]
async fn a_multi_root_batch_respects_the_response_notice_limit() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/*");
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"],"packageManager":"npm@10.0.0"}"#,
    );
    for index in 0..5 {
        let mut deps = serde_json::Map::new();
        for dep in 0..20 {
            deps.insert(
                format!("missing-{index}-{dep}"),
                serde_json::Value::String("^1.0.0".to_owned()),
            );
        }
        let package = serde_json::json!({
            "name": format!("pkg-{index}"),
            "dependencies": deps,
        });
        write(
            tmp.path(),
            &format!("packages/pkg-{index}/package.json"),
            &package.to_string(),
        );
    }
    let loaded = load(tmp.path()).await;
    let diagnostics = loaded.discovery_diagnostics().expect("runtime");
    assert!(
        diagnostics.items.len() <= 64,
        "the response notice cap was enforced: {}",
        diagnostics.items.len()
    );
}

#[tokio::test]
async fn scripts_become_tasks_with_literal_manager_argv() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/*");
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
    );
    write(
        tmp.path(),
        "packages/app/package.json",
        r#"{"name":"app","scripts":{"build":"vite build","check:translations":"node check.js","--watch":"node watch.js","bad name with spaces":"echo ok","broken":42}}"#,
    );
    let loaded = load(tmp.path()).await;
    let app = loaded
        .projects()
        .iter()
        .find(|project| project.name == "app")
        .expect("app");
    let mut names: Vec<&str> = app.tasks.keys().map(String::as_str).collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "@omni/javascript::bad name with spaces",
            "@omni/javascript::build",
            "@omni/javascript::check:translations",
        ]
    );
    let build = &app.tasks["@omni/javascript::build"];
    let Some(omni_command_config::CommandConfig::Operands(argv)) = &build.exec
    else {
        panic!("literal argv");
    };
    assert_eq!(
        argv,
        &vec![
            omni_command_config::CommandOperand::Literal("pnpm".into()),
            omni_command_config::CommandOperand::Literal("run".into()),
            omni_command_config::CommandOperand::Literal("build".into()),
        ]
    );
    let cache = loaded
        .get_cache_info("app", "@omni/javascript::build")
        .expect("cache info");
    assert!(!cache.cache_enabled);
    assert!(
        cache
            .key_input_files
            .include
            .iter()
            .any(|path| path.to_string() == "@project/package.json"),
        "{:?}",
        cache.key_input_files.include
    );
    assert!(!cache.cache_enabled, "the adapter emits no cache.enabled");
    let selector: [TaskSelector; 0] = [];
    let before = loaded
        .get_project_hash_string("app", &selector)
        .await
        .unwrap();
    write(
        tmp.path(),
        "packages/app/package.json",
        r#"{"name":"app","scripts":{"build":"echo changed"}}"#,
    );
    let reloaded = load(tmp.path()).await;
    let after = reloaded
        .get_project_hash_string("app", &selector)
        .await
        .unwrap();
    assert_ne!(before, after, "a manifest edit changes the task key");
}

#[tokio::test]
async fn js03_categories_peers_and_same_name_external_are_claimed_correctly() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/*");
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
    );
    write(
        tmp.path(),
        "pnpm-lock.yaml",
        "lockfileVersion: '9.0'\nimporters:\n  packages/app:\n    dependencies:\n      '@acme/lib': {version: link:../lib}\n      '@acme/peer-lib': {version: link:../peer-lib}\n      lodash: {version: 4.17.21}\n      same-name: {version: 1.0.0}\n    devDependencies:\n      '@acme/dev-lib': {version: link:../dev-lib}\n      '@acme/lib': {version: link:../lib}\n      dev-external: {version: 1.0.0}\n    optionalDependencies:\n      '@acme/opt-lib': {version: link:../opt-lib}\n      opt-missing: {version: 1.0.0}\n    peerDependencies:\n      '@acme/peer-lib': {version: link:../peer-lib}\n      peer-no: {version: 1.0.0}\n      peer-external: {version: 1.0.0}\npackages:\n  lodash@4.17.21: {resolution: {integrity: sha512-a}}\n  same-name@1.0.0: {resolution: {integrity: sha512-b}}\n  dev-external@1.0.0: {resolution: {integrity: sha512-c}}\n  peer-external@1.0.0: {resolution: {integrity: sha512-d}}\n",
    );
    write(
        tmp.path(),
        "packages/app/package.json",
        r#"{"name":"@acme/app","dependencies":{"@acme/lib":"^1","lodash":"^4","same-name":"^1"},"devDependencies":{"@acme/dev-lib":"^1","@acme/lib":"^1","dev-external":"^1"},"optionalDependencies":{"@acme/opt-lib":"^1","opt-missing":"^1"},"peerDependencies":{"@acme/peer-lib":"^1","peer-no":"^1","peer-external":"^1"}}"#,
    );
    for (dir, name) in [
        ("lib", "@acme/lib"),
        ("dev-lib", "@acme/dev-lib"),
        ("opt-lib", "@acme/opt-lib"),
        ("peer-lib", "@acme/peer-lib"),
        ("same-name", "same-name"),
    ] {
        write(
            tmp.path(),
            &format!("packages/{dir}/package.json"),
            &format!(r#"{{"name":"{name}"}}"#),
        );
    }
    let loaded = load(tmp.path()).await;
    let app = loaded
        .projects()
        .iter()
        .find(|project| project.name == "@acme/app")
        .expect("app");
    assert_eq!(
        app.dependencies,
        vec![
            "@acme/dev-lib".to_owned(),
            "@acme/lib".to_owned(),
            "@acme/opt-lib".to_owned(),
            "@acme/peer-lib".to_owned(),
        ],
        "all local categories edge, repeated lib is deduped, same-name external is not"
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
    assert_eq!(resolution("@acme/peer-lib"), Some("workspace"));
    assert_eq!(resolution("same-name"), Some("external"));
    assert_eq!(resolution("dev-external"), Some("external"));
    assert_eq!(resolution("peer-external"), Some("external"));
    assert_eq!(resolution("opt-missing"), Some("unresolved"));
    assert_eq!(resolution("peer-no"), Some("unresolved"));
}

#[tokio::test]
async fn an_invalid_declared_name_is_fatal_not_a_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/*");
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"]}"#,
    );
    write(tmp.path(), "packages/app/package.json", r#"{"name":""}"#);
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
    .expect_err("invalid name fails the root");
    assert!(format!("{error}").contains("package name"), "{error}");
}

fn impact_workspace(root: &Path, projects: &str) {
    write(
        root,
        "workspace.omni.yaml",
        &format!(
            "projects:\n{projects}\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n"
        ),
    );
    write(
        root,
        "package.json",
        r#"{"workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
    );
    write(
        root,
        "pnpm-lock.yaml",
        "lockfileVersion: '9.0'\nimporters:\n  packages/app:\n    dependencies:\n      '@acme/lib': {version: link:../lib}\n",
    );
    write(
        root,
        "packages/app/package.json",
        r#"{"name":"@acme/app","dependencies":{"@acme/lib":"^1.0.0"},"scripts":{"build":"echo app"}}"#,
    );
    write(
        root,
        "packages/lib/package.json",
        r#"{"name":"@acme/lib","scripts":{"build":"echo lib"}}"#,
    );
}

#[tokio::test]
async fn js_impact_selects_the_dependent_of_a_changed_project() {
    let tmp = tempfile::tempdir().unwrap();
    impact_workspace(tmp.path(), "  - packages/*");
    let loaded = load(tmp.path()).await;
    let impacted = loaded
        .impacted_projects(&[std::path::PathBuf::from(
            "packages/lib/package.json",
        )])
        .unwrap()
        .expect("plugin evidence");
    assert!(impacted.contains("@acme/app"), "{impacted:?}");
    assert!(impacted.contains("@acme/lib"), "{impacted:?}");
    let app = loaded
        .projects()
        .iter()
        .find(|project| project.name == "@acme/app")
        .expect("app");
    let build = &app.tasks["@omni/javascript::build"];
    assert!(
        build.dependencies.is_empty(),
        "discovery adds no task edges"
    );
}

#[tokio::test]
async fn js_impact_keeps_an_excluded_dependent() {
    let tmp = tempfile::tempdir().unwrap();
    impact_workspace(tmp.path(), "  - packages/app/**");
    let loaded = load(tmp.path()).await;
    let impacted = loaded
        .impacted_projects(&[std::path::PathBuf::from(
            "packages/lib/package.json",
        )])
        .unwrap()
        .expect("plugin evidence");
    assert!(impacted.contains("@acme/app"), "{impacted:?}");
}

#[tokio::test]
async fn js_shared_workspace_manifest_selects_members() {
    let tmp = tempfile::tempdir().unwrap();
    impact_workspace(tmp.path(), "  - packages/*");
    let loaded = load(tmp.path()).await;
    let impacted = loaded
        .impacted_projects(&[std::path::PathBuf::from("package.json")])
        .unwrap()
        .expect("plugin evidence");
    assert!(impacted.contains("@acme/app"), "{impacted:?}");
    assert!(impacted.contains("@acme/lib"), "{impacted:?}");
}

#[tokio::test]
async fn discovery_never_executes_a_script_body() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/*");
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"],"packageManager":"npm@10.0.0"}"#,
    );
    write(
        tmp.path(),
        "packages/app/package.json",
        r#"{"name":"app","scripts":{"build":"touch sentinel.txt"}}"#,
    );
    let loaded = load(tmp.path()).await;
    assert!(
        loaded.projects()[0]
            .tasks
            .contains_key("@omni/javascript::build")
    );
    assert!(
        !tmp.path().join("packages/app/sentinel.txt").exists(),
        "discovery must not execute the script body"
    );
}

#[tokio::test]
async fn manifest_input_survives_disabled_default_file_inputs() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "workspace.omni.yaml",
        "projects:\n  - packages/*\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    modules:\n      project_discovery:\n        apply:\n          - ./configs/apply.omni.yaml\n",
    );
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"],"packageManager":"npm@10.0.0"}"#,
    );
    write(
        tmp.path(),
        "packages/app/package.json",
        r#"{"name":"app","scripts":{"build":"echo app"}}"#,
    );
    write(
        tmp.path(),
        "configs/apply.omni.yaml",
        "tasks:\n  build:\n    cache:\n      key:\n        defaults: false\n",
    );
    let loaded = load(tmp.path()).await;
    let cache = loaded
        .get_cache_info("app", "@omni/javascript::build")
        .expect("cache info");
    assert!(!cache.key_defaults);
    assert!(
        cache
            .key_input_files
            .include
            .iter()
            .any(|path| path.to_string() == "@project/package.json"),
        "{:?}",
        cache.key_input_files.include
    );
    assert!(!cache.cache_enabled, "the adapter emits no cache.enabled");
    let selector: [TaskSelector; 0] = [];
    let before = loaded
        .get_project_hash_string("app", &selector)
        .await
        .unwrap();
    write(
        tmp.path(),
        "packages/app/package.json",
        r#"{"name":"app","scripts":{"build":"echo changed"}}"#,
    );
    let reloaded = load(tmp.path()).await;
    let after = reloaded
        .get_project_hash_string("app", &selector)
        .await
        .unwrap();
    assert_ne!(before, after, "a manifest edit changes the task key");
}

#[tokio::test]
async fn malformed_and_duplicate_declarations_fail() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/*");
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"]}"#,
    );
    write(tmp.path(), "packages/app/package.json", "{");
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
    .expect_err("malformed package.json");
    assert!(format!("{error}").to_lowercase().contains("eof"), "{error}");

    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/*");
    write(
        tmp.path(),
        "pnpm-workspace.yaml",
        "packages:\n  - packages/*\npackages:\n  - other/*\n",
    );
    write(tmp.path(), "packages/app/package.json", r#"{"name":"app"}"#);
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
    .expect_err("duplicate YAML keys");
    assert!(
        format!("{error}").to_lowercase().contains("duplicate"),
        "{error}"
    );
}

#[tokio::test]
async fn a_denied_required_read_is_fatal() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "workspace.omni.yaml",
        "projects:\n  - packages/*\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\ncapabilities:\n  rules:\n    - access: deny\n      domain: fs.read\n      patterns: [\"@workspace/packages/app/package.json\"]\n",
    );
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"],"packageManager":"npm@10.0.0"}"#,
    );
    write(tmp.path(), "packages/app/package.json", r#"{"name":"app"}"#);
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
    .expect_err("denied package.json");
    assert!(format!("{error}").contains("denied"), "{error}");
}

#[tokio::test]
async fn js_impact_is_transitive_through_selected_projects() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "workspace.omni.yaml",
        "projects:\n  - packages/*\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
    );
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
    );
    write(
        tmp.path(),
        "pnpm-lock.yaml",
        "lockfileVersion: '9.0'\nimporters:\n  packages/app:\n    dependencies:\n      app-lib: {version: link:../app-lib}\n  packages/app-lib:\n    dependencies:\n      core: {version: link:../core}\n",
    );
    write(
        tmp.path(),
        "packages/app/package.json",
        r#"{"name":"app","dependencies":{"app-lib":"^1"}}"#,
    );
    write(
        tmp.path(),
        "packages/app-lib/package.json",
        r#"{"name":"app-lib","dependencies":{"core":"^1"}}"#,
    );
    write(
        tmp.path(),
        "packages/core/package.json",
        r#"{"name":"core"}"#,
    );
    let loaded = load(tmp.path()).await;
    let impacted = loaded
        .impacted_projects(&[std::path::PathBuf::from(
            "packages/core/package.json",
        )])
        .unwrap()
        .expect("plugin evidence");
    assert!(impacted.contains("app"), "{impacted:?}");
    assert!(impacted.contains("app-lib"), "{impacted:?}");
    assert!(impacted.contains("core"), "{impacted:?}");
}

#[tokio::test]
async fn js04_an_explicit_only_project_is_a_valid_edge_target() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "workspace.omni.yaml",
        "projects:\n  - packages/app/**\n  - tools/explicit/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
    );
    write(tmp.path(), ".omniignore", "tools/explicit/package.json\n");
    write(
        tmp.path(),
        "package.json",
        r#"{"packageManager":"npm@10.0.0"}"#,
    );
    write(
        tmp.path(),
        "packages/app/package.json",
        r#"{"name":"app","dependencies":{"@tools/explicit":"link:../../tools/explicit"}}"#,
    );
    write(
        tmp.path(),
        "tools/explicit/project.omni.yaml",
        "name: tools-explicit\n",
    );
    write(
        tmp.path(),
        "tools/explicit/package.json",
        r#"{"name":"@tools/explicit"}"#,
    );
    let loaded = load(tmp.path()).await;
    let app = loaded
        .projects()
        .iter()
        .find(|project| project.name == "app")
        .expect("app");
    assert_eq!(app.dependencies, vec!["tools-explicit".to_owned()]);
    let claims = &loaded.retained_discovery().expect("runtime").claims;
    assert!(
        !claims.iter().any(|stored| matches!(
            &stored.claim,
            Claim::PackageIdentity { project_root, .. }
                if project_root.as_str() == "tools/explicit"
        )),
        "the target stayed marker-less and explicit-only"
    );
    let explicit = loaded
        .projects()
        .iter()
        .find(|project| project.name == "tools-explicit")
        .expect("explicit project");
    assert!(explicit.tasks.is_empty());
}

#[tokio::test]
async fn js02_standalone_under_an_unrelated_ancestor_is_not_owned() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/app/**");
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["other/*"],"packageManager":"pnpm@9.1.0"}"#,
    );
    write(
        tmp.path(),
        "pnpm-lock.yaml",
        "lockfileVersion: '9.0'\nimporters:\n  other/pkg: {}\n",
    );
    write(tmp.path(), "packages/app/package.json", r#"{"name":"app"}"#);
    let loaded = load(tmp.path()).await;
    assert_eq!(loaded.projects()[0].name, "app");
    let claims = &loaded.retained_discovery().expect("runtime").claims;
    assert!(
        !claims.iter().any(|stored| matches!(
            &stored.claim,
            Claim::WorkspaceMembership { .. }
        )),
        "an unrelated ancestor declaration is not ownership evidence"
    );
}

#[tokio::test]
async fn js11_excluded_tail_without_a_root_candidate_still_selects_app() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/app/**");
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
    );
    write(
        tmp.path(),
        "pnpm-lock.yaml",
        "lockfileVersion: '9.0'\nimporters:\n  packages/app:\n    dependencies:\n      app-lib: {version: link:../app-lib}\n",
    );
    write(
        tmp.path(),
        "packages/app/package.json",
        r#"{"name":"app","dependencies":{"app-lib":"^1"}}"#,
    );
    write(
        tmp.path(),
        "packages/app-lib/package.json",
        r#"{"name":"app-lib"}"#,
    );
    std::fs::create_dir_all(tmp.path().join("packages/core/src")).unwrap();
    write(
        tmp.path(),
        "packages/core/src/x.ts",
        "export const x = 1;\n",
    );
    let loaded = load(tmp.path()).await;
    let impacted = loaded
        .impacted_projects(&[std::path::PathBuf::from(
            "packages/core/src/x.ts",
        )])
        .unwrap()
        .expect("plugin evidence");
    assert!(impacted.contains("app"), "{impacted:?}");
}

#[tokio::test]
async fn js12_explicit_only_member_is_selected_from_a_shared_manifest() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "workspace.omni.yaml",
        "projects:\n  - packages/*\n  - tools/explicit/**\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
    );
    write(tmp.path(), ".omniignore", "tools/explicit/package.json\n");
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
    );
    write(tmp.path(), "packages/app/package.json", r#"{"name":"app"}"#);
    write(
        tmp.path(),
        "tools/explicit/project.omni.yaml",
        "name: tools-explicit\n",
    );
    write(
        tmp.path(),
        "tools/explicit/package.json",
        r#"{"name":"@tools/explicit"}"#,
    );
    let loaded = load(tmp.path()).await;
    let impacted = loaded
        .impacted_projects(&[std::path::PathBuf::from("package.json")])
        .unwrap()
        .expect("plugin evidence");
    assert!(impacted.contains("app"), "{impacted:?}");
    assert!(impacted.contains("tools-explicit"), "{impacted:?}");
}

#[tokio::test]
async fn js12_cyclic_retained_evidence_terminates() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/*");
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
    );
    write(
        tmp.path(),
        "pnpm-lock.yaml",
        "lockfileVersion: '9.0'\nimporters:\n  packages/a:\n    dependencies:\n      b: {version: link:../b}\n  packages/b:\n    dependencies:\n      a: {version: link:../a}\n",
    );
    write(
        tmp.path(),
        "packages/a/package.json",
        r#"{"name":"a","dependencies":{"b":"^1"}}"#,
    );
    write(
        tmp.path(),
        "packages/b/package.json",
        r#"{"name":"b","dependencies":{"a":"^1"}}"#,
    );
    let loaded = load(tmp.path()).await;
    let impacted = loaded
        .impacted_projects(&[std::path::PathBuf::from(
            "packages/a/package.json",
        )])
        .unwrap()
        .expect("plugin evidence");
    assert!(impacted.contains("a"), "{impacted:?}");
    assert!(impacted.contains("b"), "{impacted:?}");
}

#[tokio::test]
async fn extend_root_explicit_task_keeps_its_key_when_the_builtin_is_enabled() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "workspace.omni.yaml",
        "projects:\n  - packages/*\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    modules:\n      project_discovery:\n        options:\n          infer_project_edges: false\n",
    );
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"],"packageManager":"npm@10.0.0"}"#,
    );
    write(
        tmp.path(),
        "packages/app/package.json",
        r#"{"name":"app","scripts":{"build":"echo app"}}"#,
    );
    write(
        tmp.path(),
        "packages/app/project.omni.yaml",
        "name: app\ntasks:\n  lint:\n    exec: echo explicit\n    cache:\n      key:\n        defaults: false\n",
    );
    let loaded = load(tmp.path()).await;
    let cache = loaded
        .get_cache_info("app", "lint")
        .expect("explicit task cache info");
    assert!(!cache.key_defaults);
    assert!(
        !cache
            .key_input_files
            .include
            .iter()
            .any(|path| path.to_string() == "@project/package.json"),
        "the explicit task does not gain the inferred manifest input: {:?}",
        cache.key_input_files.include
    );
    let selector = [TaskSelector::exact("lint")];
    let before = loaded
        .get_project_hash_string("app", &selector)
        .await
        .unwrap();
    write(
        tmp.path(),
        "packages/app/package.json",
        r#"{"name":"app","scripts":{"build":"echo changed"}}"#,
    );
    let reloaded = load(tmp.path()).await;
    let after = reloaded
        .get_project_hash_string("app", &selector)
        .await
        .unwrap();
    assert_eq!(before, after, "an unrelated manifest edit keeps the key");
}

#[tokio::test]
async fn inferred_edges_do_not_add_a_collector_input_to_an_explicit_task() {
    let tmp = tempfile::tempdir().unwrap();
    write(
        tmp.path(),
        "workspace.omni.yaml",
        "projects:\n  - packages/*\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
    );
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"],"packageManager":"npm@10.0.0"}"#,
    );
    write(
        tmp.path(),
        "packages/app/package.json",
        r#"{"name":"app","version":"1.0.0","dependencies":{"lib":"link:../lib"},"scripts":{"build":"echo a"}}"#,
    );
    write(
        tmp.path(),
        "packages/app/project.omni.yaml",
        "name: app\ntasks:\n  lint:\n    exec: echo explicit\n    cache:\n      key:\n        defaults: false\n",
    );
    write(
        tmp.path(),
        "packages/lib/package.json",
        r#"{"name":"lib","version":"1.0.0"}"#,
    );
    let loaded = load(tmp.path()).await;
    let app = loaded
        .projects()
        .iter()
        .find(|project| project.name == "app")
        .expect("app");
    assert_eq!(app.dependencies, vec!["lib".to_owned()]);
    let cache = loaded
        .get_cache_info("app", "lint")
        .expect("explicit task cache info");
    assert!(
        !cache
            .key_input_files
            .include
            .iter()
            .any(|path| path.to_string() == "@project/package.json"),
        "the inferred manifest input stays on the inferred task: {:?}",
        cache.key_input_files.include
    );
    let inferred = loaded
        .get_cache_info("app", "@omni/javascript::build")
        .expect("the inferred task still exists");
    assert!(
        inferred
            .key_input_files
            .include
            .iter()
            .any(|path| path.to_string() == "@project/package.json"),
        "{:?}",
        inferred.key_input_files.include
    );
    let inferred_selector = [TaskSelector::exact("@omni/javascript::build")];
    let inferred_before = loaded
        .get_project_hash_string("app", &inferred_selector)
        .await
        .unwrap();
    write(
        tmp.path(),
        "packages/app/package.json",
        r#"{"name":"app","version":"1.0.0","dependencies":{"lib":"link:../lib"},"scripts":{"build":"echo b"}}"#,
    );
    let reloaded = load(tmp.path()).await;
    let inferred_after = reloaded
        .get_project_hash_string("app", &inferred_selector)
        .await
        .unwrap();
    assert_ne!(
        inferred_before, inferred_after,
        "the inferred task key moves with the manifest input"
    );
}

#[tokio::test]
async fn a_normal_file_target_does_not_borrow_a_dev_link_confirmation() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/*");
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"],"packageManager":"npm@10.0.0"}"#,
    );
    write(
        tmp.path(),
        "packages/app/package.json",
        r#"{"name":"app","dependencies":{"lib":"file:../lib"},"devDependencies":{"lib":"link:../tools"}}"#,
    );
    write(tmp.path(), "packages/lib/package.json", r#"{"name":"lib"}"#);
    let loaded = load(tmp.path()).await;
    let target = |path: &str| {
        loaded
            .retained_discovery()
            .expect("runtime")
            .claims
            .iter()
            .find_map(|stored| match &stored.claim {
                Claim::PackageDependency {
                    dependency_name,
                    requested:
                        omni_plugin::RequestedDependency {
                            source:
                                Some(omni_plugin::SourceDescriptor::Path {
                                    path: declared,
                                    ..
                                }),
                            ..
                        },
                    resolution,
                    ..
                } if dependency_name == "lib" && declared.as_str() == path => {
                    Some(match resolution {
                        omni_plugin::DependencyResolution::Workspace {
                            project_root,
                        } => project_root.as_str().to_owned(),
                        omni_plugin::DependencyResolution::Unresolved {
                            ..
                        } => "unresolved".to_owned(),
                        omni_plugin::DependencyResolution::External {} => {
                            "external".to_owned()
                        }
                    })
                }
                _ => None,
            })
    };
    assert_eq!(target("../lib").as_deref(), Some("packages/lib"));
    assert_eq!(target("../tools").as_deref(), Some("unresolved"));
}

#[tokio::test]
async fn inspection_reports_the_builtin_activation_and_root() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/*");
    write(
        tmp.path(),
        "package.json",
        r#"{"workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
    );
    write(tmp.path(), "packages/app/package.json", r#"{"name":"app"}"#);

    let loaded = load(tmp.path()).await;
    let inspection = loaded.plugin_inspection().expect("inspection");
    let activation = inspection
        .activations
        .iter()
        .find(|activation| activation.effective_id == "@omni/javascript")
        .expect("builtin activation");
    assert_eq!(activation.canonical_name, "@omni/javascript");
    assert_eq!(activation.runtime, "native");
    assert_eq!(activation.version, "0.1.0");
    assert!(activation.artifact.is_some());
    assert_eq!(activation.declared.package_systems.publishes, vec!["npm"]);
    assert_eq!(activation.effective.package_systems.consumes, vec!["npm"]);
    assert!(activation.dependencies.is_empty());
    assert_ne!(
        activation.inference_cache.reason.as_deref(),
        Some("inference-inputs-unavailable"),
        "the pass uses the captured input view, not the unavailable stored runtime"
    );
    assert!(
        activation
            .declared
            .claims
            .publishes
            .contains(&"package-identity".to_owned())
    );
    assert!(!inspection.roots.is_empty());
    assert!(
        inspection
            .roots
            .iter()
            .any(|root| root.project_name.as_deref() == Some("app"))
    );
    assert!(inspection.roots.iter().any(|root| {
        root.dispositions
            .iter()
            .any(|disposition| disposition.activation == "@omni/javascript")
    }));
}

#[tokio::test]
async fn a_pnpm_workspace_without_packages_still_loads() {
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - packages/*");
    write(
        tmp.path(),
        "package.json",
        r#"{"packageManager":"pnpm@9.1.0"}"#,
    );
    write(
        tmp.path(),
        "pnpm-workspace.yaml",
        "catalog:\n  react: ^19.0.0\n",
    );
    write(tmp.path(), "packages/app/package.json", r#"{"name":"app"}"#);
    let loaded = load(tmp.path()).await;
    assert_eq!(loaded.projects()[0].name, "app");
}
