//! RFC 0024 P10.2: JS ownership, naming and membership through the real
//! builtin registration.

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
