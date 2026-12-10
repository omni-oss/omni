// Contained tracked inputs are Unsupported on macOS, so the builtin adapters
// cannot run there yet; the shared discovery tests cover that fallback.
#![cfg(all(feature = "plugin-native-builtins", not(target_os = "macos")))]

//! RFC 0024 P15: the JS01-JS12 and CG01-CG10 contract fixtures through the
//! real builtin adapters. Executable fixtures build their workspace from the
//! fixture case inputs; the documented-only fixtures name the adapter test
//! that owns them, and a guard checks that the test exists.

use std::path::Path;

use omni_command_config::{CommandConfig, CommandOperand};
use omni_context::Context;
use omni_plugin::test_support::load_fixture;
use omni_plugin::{Claim, DependencyResolution};
use omni_tracing_subscriber::TracingConfig;
use serde_json::Value;
use system_traits::impls::RealSys;

fn write(root: &Path, path: &str, contents: &str) {
    let path = root.join(path);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, contents).unwrap();
}

async fn try_load(
    root: &Path,
) -> Result<omni_context::LoadedContext<RealSys>, String> {
    Context::new(
        RealSys,
        "dev",
        root,
        false,
        ".omni",
        None,
        &TracingConfig::disabled(),
    )
    .map_err(|e| format!("{e:?}"))?
    .with_builtin_plugin_discovery()
    .map_err(|e| format!("{e:?}"))?
    .into_loaded()
    .await
    .map_err(|e| format!("{e:?}"))
}

fn workspace(root: &Path, projects: &str, plugin: &str, options: &str) {
    write(
        root,
        "workspace.omni.yaml",
        &format!(
            "projects:\n{projects}\nplugins:\n  - source: builtin\n    name: \"{plugin}\"\n{options}"
        ),
    );
}

fn argv(task: &CommandConfig) -> Vec<String> {
    let CommandConfig::Operands(operands) = task else {
        panic!("literal argv expected");
    };
    operands
        .iter()
        .map(|operand| match operand {
            CommandOperand::Literal(text) => text.clone(),
            other => panic!("non-literal operand {other:?}"),
        })
        .collect()
}

fn fixture_argv(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|operand| operand["literal"].as_str().unwrap().to_owned())
        .collect()
}

const NOTICE_CODES: &[&str] = &[
    "plugin_builtins_unresolved_dependency",
    "plugin_builtins_partial_workspace",
    "plugin_builtins_development_only_dependency",
];

fn has_notice(loaded: &omni_context::LoadedContext<RealSys>) -> bool {
    loaded
        .discovery_diagnostics()
        .expect("runtime")
        .items
        .iter()
        .any(|item| NOTICE_CODES.contains(&item.code.as_str()))
}

fn has_claim(
    loaded: &omni_context::LoadedContext<RealSys>,
    name: &str,
) -> bool {
    loaded
        .retained_discovery()
        .expect("runtime")
        .claims
        .iter()
        .any(|stored| {
            matches!(
                &stored.claim,
                Claim::PackageDependency { dependency_name, .. }
                    if dependency_name == name
            )
        })
}

fn fixture_strings(value: &Value) -> Vec<String> {
    let mut items: Vec<String> = value
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry.as_str().unwrap().to_owned())
        .collect();
    items.sort();
    items
}

fn dependency_roots(
    loaded: &omni_context::LoadedContext<RealSys>,
    dependencies: &[String],
) -> Vec<String> {
    let root = loaded.root_dir();
    let mut roots: Vec<String> = dependencies
        .iter()
        .map(|dep_name| {
            let target = loaded
                .projects()
                .iter()
                .find(|candidate| candidate.name == *dep_name)
                .unwrap_or_else(|| {
                    panic!(
                        "dependency `{dep_name}` not found in loaded projects"
                    )
                });
            let rel = target.dir.strip_prefix(root).unwrap_or(&target.dir);
            let text = rel.to_string_lossy().replace('\\', "/");
            if text.is_empty() {
                ".".to_owned()
            } else {
                text
            }
        })
        .collect();
    roots.sort();
    roots
}

fn retained_workspace_claims(
    loaded: &omni_context::LoadedContext<RealSys>,
    publisher_root: &str,
    edge_roots: &[String],
) -> Vec<String> {
    let mut roots: Vec<String> =
        loaded
            .retained_discovery()
            .expect("runtime")
            .claims
            .iter()
            .filter_map(|stored| {
                if stored.root.as_str() != publisher_root {
                    return None;
                }
                match &stored.claim {
                    Claim::PackageDependency {
                        source_root,
                        resolution:
                            DependencyResolution::Workspace { project_root },
                        ..
                    } if source_root.as_str() == publisher_root
                        && !edge_roots
                            .iter()
                            .any(|edge| edge == project_root.as_str()) =>
                    {
                        Some(project_root.as_str().to_owned())
                    }
                    _ => None,
                }
            })
            .collect();
    roots.sort();
    roots
}

fn lockfile(manager: &str) -> (&'static str, &'static str) {
    match manager {
        "pnpm" => ("pnpm-lock.yaml", "lockfileVersion: '9.0'\n"),
        "yarn" => ("yarn.lock", "# yarn lockfile v1\n"),
        "npm" => ("package-lock.json", "{\"lockfileVersion\":3}"),
        other => panic!("unknown manager {other}"),
    }
}

async fn js_manager(
    explicit: Option<&str>,
    field: Option<&str>,
    lockfiles: &[&str],
    script: &str,
) -> Result<Vec<String>, String> {
    let tmp = tempfile::tempdir().unwrap();
    let options = explicit
        .map(|m| {
            format!(
                "    modules:\n      project_discovery:\n        options:\n          package_manager: {m}\n"
            )
        })
        .unwrap_or_default();
    workspace(tmp.path(), "  - packages/*", "@omni/javascript", &options);
    let declaration = field
        .map(|f| format!(r#","packageManager":"{f}""#))
        .unwrap_or_default();
    write(
        tmp.path(),
        "package.json",
        &format!(r#"{{"workspaces":["packages/*"]{declaration}}}"#),
    );
    for manager in lockfiles {
        let (name, body) = lockfile(manager);
        write(tmp.path(), name, body);
    }
    write(
        tmp.path(),
        "packages/app/package.json",
        &format!(r#"{{"name":"app","scripts":{{"{script}":"x"}}}}"#),
    );
    let loaded = try_load(tmp.path()).await?;
    let app = loaded
        .projects()
        .iter()
        .find(|p| p.name == "app")
        .ok_or("no app")?;
    let task = app
        .tasks
        .get(&format!("@omni/javascript::{script}"))
        .ok_or("no script task")?;
    Ok(argv(task.exec.as_ref().ok_or("no exec")?))
}

#[tokio::test]
async fn js01_manager_precedence() {
    let f = load_fixture("javascript", "JS01");
    let expected = f["expected"]["cases"].as_array().unwrap();
    for (index, case) in
        f["input"]["cases"].as_array().unwrap().iter().enumerate()
    {
        let lockfiles: Vec<&str> = case["lockfile_managers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        let got = js_manager(
            case["explicit_option"].as_str(),
            case["package_manager_field"].as_str(),
            &lockfiles,
            "build",
        )
        .await;
        let want = &expected[index];
        match want["manager"].as_str() {
            Some(manager) => {
                let got =
                    got.unwrap_or_else(|e| panic!("JS01 case {index}: {e}"));
                assert_eq!(got[0], manager, "JS01 case {index}");
            }
            None => {
                let error = got.expect_err(&format!("JS01 case {index}"));
                let needle = match want["error"].as_str().unwrap() {
                    "ambiguous_manager" => "ambiguous package manager",
                    "invalid_declaration" => "packageManager",
                    other => panic!("unknown error {other}"),
                };
                assert!(error.contains(needle), "JS01 case {index}: {error}");
            }
        }
    }
}

#[tokio::test]
async fn js05_inferred_script_argv_per_manager() {
    let f = load_fixture("javascript", "JS05");
    for (index, case) in
        f["input"]["cases"].as_array().unwrap().iter().enumerate()
    {
        if f["expected"]["cases"][index]["classification"] != "valid" {
            continue;
        }
        let manager = case["manager"].as_str().unwrap();
        let script = case["script"].as_str().unwrap();
        let got =
            js_manager(None, Some(&format!("{manager}@1.0.0")), &[], script)
                .await
                .unwrap_or_else(|e| panic!("JS05 case {index}: {e}"));
        assert_eq!(got, fixture_argv(&case["argv"]), "JS05 case {index}");
    }
}

#[tokio::test]
async fn js03_dependency_kinds_map_to_edges_claims_and_notices() {
    let f = load_fixture("javascript", "JS03");
    for (index, case) in
        f["input"]["cases"].as_array().unwrap().iter().enumerate()
    {
        let tmp = tempfile::tempdir().unwrap();
        let selected = case["target_selected"].as_bool().unwrap();
        workspace(
            tmp.path(),
            if selected {
                "  - packages/*"
            } else {
                "  - packages/app/**"
            },
            "@omni/javascript",
            "",
        );
        write(
            tmp.path(),
            "package.json",
            r#"{"workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
        );
        let kind = case["kinds"][0].as_str().unwrap();
        let resolution = case["resolution"].as_str().unwrap();
        let supplier = case["peer_supplier_evidence"].as_bool().unwrap_or(true);
        write(
            tmp.path(),
            "packages/app/package.json",
            &format!(r#"{{"name":"app","{kind}":{{"@acme/lib":"^1"}}}}"#),
        );
        if resolution != "unresolved" {
            write(
                tmp.path(),
                "packages/lib/package.json",
                r#"{"name":"@acme/lib"}"#,
            );
        }
        let entry = match resolution {
            "workspace" => Some("{version: link:../lib}"),
            "external" => Some("{version: 1.0.0}"),
            _ => None,
        };
        let mut lock = String::from(
            "lockfileVersion: '9.0'\nimporters:\n  packages/app:\n",
        );
        if let Some(entry) = entry {
            let section = if kind == "peerDependencies" && supplier {
                "dependencies"
            } else {
                kind
            };
            lock.push_str(&format!(
                "    {section}:\n      '@acme/lib': {entry}\n"
            ));
        }
        if resolution == "external" {
            lock.push_str("packages:\n  '@acme/lib@1.0.0': {resolution: {integrity: sha512-a}}\n");
        }
        write(tmp.path(), "pnpm-lock.yaml", &lock);
        let loaded = try_load(tmp.path())
            .await
            .unwrap_or_else(|e| panic!("JS03 case {index}: {e}"));
        let app = loaded.projects().iter().find(|p| p.name == "app").unwrap();
        let want = &f["expected"]["cases"][index];
        assert_eq!(
            !app.dependencies.is_empty(),
            want["edge"].as_bool().unwrap(),
            "JS03 case {index} edge"
        );
        assert_eq!(
            has_claim(&loaded, "@acme/lib"),
            want["claim"].as_bool().unwrap(),
            "JS03 case {index} claim"
        );
        assert_eq!(
            has_notice(&loaded),
            want["notice"].as_bool().unwrap(),
            "JS03 case {index} notice"
        );
    }
}

#[tokio::test]
async fn js04_partial_workspace_keeps_evidence_without_an_edge() {
    let f = load_fixture("javascript", "JS04");
    for (index, case) in
        f["input"]["cases"].as_array().unwrap().iter().enumerate()
    {
        let tmp = tempfile::tempdir().unwrap();
        let target = case["confirmed_local_dependencies"][0].as_str().unwrap();
        let selected: Vec<&str> = case["selected_projects"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        let explicit_only = !target.starts_with("packages/");
        let projects: String = selected
            .iter()
            .map(|root| format!("  - {root}/**"))
            .collect::<Vec<_>>()
            .join("\n");
        workspace(tmp.path(), &projects, "@omni/javascript", "");
        write(
            tmp.path(),
            ".omniignore",
            &if explicit_only {
                format!("{target}/package.json\n")
            } else {
                String::new()
            },
        );
        write(
            tmp.path(),
            "package.json",
            r#"{"packageManager":"npm@10.0.0"}"#,
        );
        write(
            tmp.path(),
            "packages/app/package.json",
            &format!(
                r#"{{"name":"app","dependencies":{{"@t/target":"link:../../{target}"}}}}"#
            ),
        );
        write(
            tmp.path(),
            &format!("{target}/package.json"),
            r#"{"name":"@t/target"}"#,
        );
        if explicit_only {
            write(
                tmp.path(),
                &format!("{target}/project.omni.yaml"),
                "name: target\n",
            );
        }
        let loaded = try_load(tmp.path())
            .await
            .unwrap_or_else(|e| panic!("JS04 case {index}: {e}"));
        let app = loaded.projects().iter().find(|p| p.name == "app").unwrap();
        let want = &f["expected"]["cases"][index];
        let edge_roots = dependency_roots(&loaded, &app.dependencies);
        assert_eq!(
            edge_roots,
            fixture_strings(&want["edges"]),
            "JS04 case {index} edges"
        );
        assert_eq!(
            retained_workspace_claims(&loaded, "packages/app", &edge_roots),
            fixture_strings(&want["retained_claims"]),
            "JS04 case {index} retained_claims"
        );
        assert_eq!(
            has_notice(&loaded),
            want["notice"].as_bool().unwrap(),
            "JS04 case {index} notice"
        );
    }
}

fn cargo_workspace(root: &Path, projects: &str) {
    workspace(root, projects, "@omni/rust", "");
    write(
        root,
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/*\"]\n",
    );
    write(root, "Cargo.lock", "version = 3\n");
}

#[tokio::test]
async fn cg02_dependency_kinds_map_to_edges_claims_and_notices() {
    let f = load_fixture("cargo", "CG02");
    for (index, case) in
        f["input"]["cases"].as_array().unwrap().iter().enumerate()
    {
        let tmp = tempfile::tempdir().unwrap();
        let selected = case["target_selected"].as_bool().unwrap();
        cargo_workspace(
            tmp.path(),
            if selected {
                "  - crates/*"
            } else {
                "  - crates/app/**"
            },
        );
        let external = case["resolution"] == "external";
        let spec = if external {
            "\"1.0\"".to_owned()
        } else {
            "{ path = \"../lib\" }".to_owned()
        };
        let mut manifest =
            String::from("[package]\nname = \"app\"\nversion = \"0.1.0\"\n");
        for kind in case["kinds"].as_array().unwrap() {
            let section = match kind.as_str().unwrap() {
                "normal" => "dependencies",
                "build" => "build-dependencies",
                "dev" => "dev-dependencies",
                other => panic!("kind {other}"),
            };
            manifest.push_str(&format!("\n[{section}]\nlib = {spec}\n"));
        }
        write(tmp.path(), "crates/app/Cargo.toml", &manifest);
        write(
            tmp.path(),
            "crates/lib/Cargo.toml",
            "[package]\nname = \"lib\"\nversion = \"0.1.0\"\n",
        );
        let loaded = try_load(tmp.path())
            .await
            .unwrap_or_else(|e| panic!("CG02 case {index}: {e}"));
        let app = loaded.projects().iter().find(|p| p.name == "app").unwrap();
        let want = &f["expected"]["cases"][index];
        assert_eq!(
            !app.dependencies.is_empty(),
            want["edge"].as_bool().unwrap(),
            "CG02 case {index} edge"
        );
        assert_eq!(
            has_claim(&loaded, "lib"),
            want["claim"].as_bool().unwrap(),
            "CG02 case {index} claim"
        );
        assert_eq!(
            has_notice(&loaded),
            want["notice"].as_bool().unwrap(),
            "CG02 case {index} notice"
        );
    }
}

#[tokio::test]
async fn cg03_partial_workspace_keeps_evidence_without_an_edge() {
    let f = load_fixture("cargo", "CG03");
    for (index, case) in
        f["input"]["cases"].as_array().unwrap().iter().enumerate()
    {
        let tmp = tempfile::tempdir().unwrap();
        let projects: String = case["selected_projects"]
            .as_array()
            .unwrap()
            .iter()
            .map(|root| format!("  - {}/**", root.as_str().unwrap()))
            .collect::<Vec<_>>()
            .join("\n");
        cargo_workspace(tmp.path(), &projects);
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
        let loaded = try_load(tmp.path())
            .await
            .unwrap_or_else(|e| panic!("CG03 case {index}: {e}"));
        let app = loaded.projects().iter().find(|p| p.name == "app").unwrap();
        let want = &f["expected"]["cases"][index];
        let edge_roots = dependency_roots(&loaded, &app.dependencies);
        assert_eq!(
            edge_roots,
            fixture_strings(&want["edges"]),
            "CG03 case {index} edges"
        );
        assert_eq!(
            retained_workspace_claims(&loaded, "crates/app", &edge_roots),
            fixture_strings(&want["retained_claims"]),
            "CG03 case {index} retained_claims"
        );
        assert_eq!(has_notice(&loaded), want["notice"].as_bool().unwrap());
    }
}

#[tokio::test]
async fn cg04_inferred_cargo_tasks_target_the_package() {
    let f = load_fixture("cargo", "CG04");
    let tmp = tempfile::tempdir().unwrap();
    workspace(tmp.path(), "  - crates/core/**", "@omni/rust", "");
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
    let loaded = try_load(tmp.path()).await.unwrap();
    let core = &loaded.projects()[0];
    for case in f["input"]["cases"].as_array().unwrap() {
        let wanted = fixture_argv(&case["argv"]);
        if wanted.iter().any(|a| a == "--workspace") {
            // The workspace-wide form is a valid wire value that the adapter
            // must never infer: no inferred task may carry it.
            for task in core.tasks.values() {
                assert!(
                    !argv(task.exec.as_ref().unwrap())
                        .contains(&"--workspace".to_owned())
                );
            }
            continue;
        }
        let name = format!("@omni/rust::{}", case["task"].as_str().unwrap());
        let task = core.tasks.get(&name).unwrap_or_else(|| panic!("{name}"));
        assert_eq!(argv(task.exec.as_ref().unwrap()), wanted, "{name}");
    }
}

/// Documented-only fixtures: the adapter test that owns each one.
const DOCUMENTED_OWNERS: &[(&str, &str, &str, &str)] = &[
    (
        "javascript",
        "JS02",
        "builtin_javascript.rs",
        "js02_standalone_under_an_unrelated_ancestor_is_not_owned",
    ),
    (
        "javascript",
        "JS06",
        "builtin_javascript.rs",
        "scripts_become_tasks_with_literal_manager_argv",
    ),
    (
        "javascript",
        "JS07",
        "builtin_javascript.rs",
        "scripts_become_tasks_with_literal_manager_argv",
    ),
    (
        "javascript",
        "JS08",
        "builtin_javascript.rs",
        "discovery_never_executes_a_script_body",
    ),
    (
        "javascript",
        "JS09",
        "builtin_javascript.rs",
        "malformed_and_duplicate_declarations_fail",
    ),
    (
        "javascript",
        "JS10",
        "builtin_javascript.rs",
        "pnpm_and_package_json_lists_are_both_checked",
    ),
    (
        "javascript",
        "JS11",
        "builtin_javascript.rs",
        "js_impact_keeps_an_excluded_dependent",
    ),
    (
        "javascript",
        "JS12",
        "builtin_javascript.rs",
        "js_shared_workspace_manifest_selects_members",
    ),
    (
        "cargo",
        "CG01",
        "builtin_rust.rs",
        "cg01_cg03_implicit_path_member_claims_are_published",
    ),
    (
        "cargo",
        "CG05",
        "builtin_rust.rs",
        "p11_task_narrowing_and_workspace_cache_inputs",
    ),
    (
        "cargo",
        "CG06",
        "builtin_rust.rs",
        "cargo_included_cycles_error_and_dev_cycles_are_allowed",
    ),
    (
        "cargo",
        "CG07",
        "builtin_rust.rs",
        "cargo_transitive_dev_chain_and_shared_manifest_select",
    ),
    (
        "cargo",
        "CG08",
        "builtin_rust.rs",
        "cargo_dependency_categories_workspace_inheritance_and_edges",
    ),
    (
        "cargo",
        "CG09",
        "builtin_rust.rs",
        "cg09_target_specific_and_renamed_dependencies_are_claims",
    ),
    (
        "cargo",
        "CG10",
        "builtin_rust.rs",
        "cg10_unresolved_inheritance_and_toolchain_do_not_change_tasks",
    ),
];

#[test]
fn documented_adapter_fixtures_name_an_existing_owning_test() {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    for (family, id, file, name) in DOCUMENTED_OWNERS {
        let fixture = load_fixture(family, id);
        assert_eq!(fixture["executable"].as_bool(), Some(false), "{id}");
        let source = std::fs::read_to_string(tests.join(file)).unwrap();
        assert!(
            source.contains(&format!("fn {name}(")),
            "{id}: owning test {name} is missing from {file}"
        );
    }
    assert_eq!(DOCUMENTED_OWNERS.len(), 15);
}
