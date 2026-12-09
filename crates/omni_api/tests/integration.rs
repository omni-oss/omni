//! Integration tests for `omni_api`.
//!
//! Each test creates a minimal but valid workspace in a temporary directory,
//! constructs an `OmniApi` backed by that workspace, and asserts the expected
//! behaviour of each operation.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use omni_api::{
    CachePruneRequest, EnvRequest, OmniApi, ProjectConfigResponse,
    ProjectListEntry, ProjectListRequest, ProjectSelector,
    RemoteSourcesInstallRequest, SchemaKind, SubsystemSelection,
    handle_config_schema,
};
use omni_generator_configurations::{Generator, OmniPath};
use omni_messages::NoopSubscriber;
use omni_tracing_subscriber::TracingConfig;
use system_traits::impls::RealSys;

// ── Test-workspace helpers ────────────────────────────────────────────────────

/// Write a minimal workspace with one project to `dir`.
fn write_workspace(dir: &Path) {
    std::fs::write(
        dir.join("workspace.omni.yaml"),
        "projects:\n  - \"projects/**\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("projects/alpha")).unwrap();
    std::fs::write(
        dir.join("projects/alpha/project.omni.yaml"),
        "name: alpha\ntasks:\n  build:\n    exec: echo \"alpha\"\n",
    )
    .unwrap();
}

/// Build an `OmniApi` from the given workspace directory (no setup / keyring).
fn make_api(dir: &Path) -> OmniApi<RealSys, NoopSubscriber> {
    let ctx = omni_context::Context::new(
        RealSys,
        "development",
        dir,
        false,
        "workspace.omni.yaml",
        None,
        &TracingConfig::disabled(),
    )
    .expect("context creation failed")
    // Keep remote sources in the workspace, never the developer's real
    // per-user store.
    .with_sources_dir(Some(dir.join(".omni/sources/store")))
    .expect("sources dir");
    OmniApi::new_with_sys(ctx, NoopSubscriber)
}

#[tokio::test]
async fn cache_prune_rejects_conflicting_inventory_modes() {
    let root = tempfile::tempdir().unwrap();
    write_workspace(root.path());
    let api = make_api(root.path());
    let error = api
        .cache_prune(CachePruneRequest {
            orphan: true,
            stale: true,
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("orphan pruning cannot be combined with stale")
    );
}

// ── config_schema (no workspace needed) ──────────────────────────────────────

#[test]
fn config_schema_workspace_is_json_object() {
    let resp = handle_config_schema(SchemaKind::Workspace).expect("schema");
    assert!(resp.schema.is_object());
}

#[test]
fn config_schema_project_is_json_object() {
    let resp = handle_config_schema(SchemaKind::Project).expect("schema");
    assert!(resp.schema.is_object());
}

#[test]
fn config_schema_generator_is_json_object() {
    let resp = handle_config_schema(SchemaKind::Generator).expect("schema");
    assert!(resp.schema.is_object());
}

// ── OmniApiBuilder ────────────────────────────────────────────────────────────

#[test]
fn builder_with_real_workspace_succeeds() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_workspace(tmp.path());

    let result = OmniApi::builder()
        .root_dir(tmp.path())
        .with_setup(false)
        .build();

    assert!(
        result.is_ok(),
        "builder should succeed with a valid workspace"
    );
}

#[test]
fn builder_fails_without_workspace_file() {
    let tmp = tempfile::TempDir::new().unwrap();
    let result = OmniApi::builder()
        .root_dir(tmp.path())
        .with_setup(false)
        .build();
    assert!(
        result.is_err(),
        "builder should fail without a workspace file"
    );
}

// ── project ───────────────────────────────────────────────────────────────────

#[tokio::test]
async fn project_list_contains_alpha() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_workspace(tmp.path());
    let api = make_api(tmp.path());

    let entries = api
        .project_list(ProjectListRequest::default())
        .await
        .expect("project list");
    assert!(
        entries.iter().any(|e| e.name == "alpha"),
        "expected 'alpha' in project list, got {entries:?}"
    );
}

/// Write a workspace containing one config of every kind:
///
/// - `app`, `lib`: runnable projects (`app` extends the three others)
/// - `tpl`: discovered, `base: true`
/// - `shared-base`: reached only through `extends`, `base: true`
/// - `shared-common`: reached only through `extends`, not base
fn write_mixed_workspace(dir: &Path) {
    let files = [
        ("workspace.omni.yaml", "projects:\n  - \"apps/**\"\n"),
        (
            "apps/app/project.omni.yaml",
            "name: app\nextends:\n  - ../tpl/project.omni.yaml\n  - ../../shared/base.omni.yaml\n  - ../../shared/common.omni.yaml\n",
        ),
        ("apps/lib/project.omni.yaml", "name: lib\n"),
        ("apps/tpl/project.omni.yaml", "name: tpl\nbase: true\n"),
        ("shared/base.omni.yaml", "name: shared-base\nbase: true\n"),
        ("shared/common.omni.yaml", "name: shared-common\n"),
    ];

    for (path, contents) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }
}

async fn listed_names(
    api: &OmniApi<RealSys, NoopSubscriber>,
    req: ProjectListRequest,
) -> Vec<String> {
    api.project_list(req)
        .await
        .expect("project list")
        .into_iter()
        .map(|e| e.name)
        .collect()
}

#[tokio::test]
async fn project_list_visibility_flags() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_mixed_workspace(tmp.path());
    let api = make_api(tmp.path());

    let request = |include_base, include_extended, all| ProjectListRequest {
        include_base,
        include_extended,
        all,
    };
    let every = ["app", "lib", "shared-base", "shared-common", "tpl"];

    let cases: [(ProjectListRequest, &[&str]); 8] = [
        (request(false, false, false), &["app", "lib"]),
        (
            request(true, false, false),
            &["app", "lib", "shared-base", "tpl"],
        ),
        (
            request(false, true, false),
            &["app", "lib", "shared-base", "shared-common"],
        ),
        (request(true, true, false), &every),
        (request(false, false, true), &every),
        (request(true, false, true), &every),
        (request(false, true, true), &every),
        (request(true, true, true), &every),
    ];

    for (req, expected) in cases {
        let label = format!("{req:?}");
        assert_eq!(listed_names(&api, req).await, expected, "{label}");
    }
}

#[tokio::test]
async fn project_list_entries_carry_relative_paths_and_flags() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_mixed_workspace(tmp.path());
    let api = make_api(tmp.path());

    let entries = api
        .project_list(ProjectListRequest {
            all: true,
            ..Default::default()
        })
        .await
        .expect("project list");

    let entry = |name: &str, path: &str, base, discovered| ProjectListEntry {
        name: name.to_string(),
        path: path.to_string(),
        base,
        discovered,
    };

    assert_eq!(
        entries,
        [
            entry("app", "apps/app/project.omni.yaml", false, true),
            entry("lib", "apps/lib/project.omni.yaml", false, true),
            entry("shared-base", "shared/base.omni.yaml", true, false),
            entry("shared-common", "shared/common.omni.yaml", false, false),
            entry("tpl", "apps/tpl/project.omni.yaml", true, true),
        ]
    );
}

#[tokio::test]
async fn project_list_sorts_same_name_by_path() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_mixed_workspace(tmp.path());
    std::fs::create_dir_all(tmp.path().join("apps/b-tpl")).unwrap();
    std::fs::write(
        tmp.path().join("apps/b-tpl/project.omni.yaml"),
        "name: tpl\nbase: true\n",
    )
    .unwrap();
    let api = make_api(tmp.path());

    let paths = api
        .project_list(ProjectListRequest {
            include_base: true,
            ..Default::default()
        })
        .await
        .expect("project list")
        .into_iter()
        .filter(|e| e.name == "tpl")
        .map(|e| e.path)
        .collect::<Vec<_>>();

    assert_eq!(
        paths,
        ["apps/b-tpl/project.omni.yaml", "apps/tpl/project.omni.yaml"]
    );
}

#[tokio::test]
async fn project_list_default_matches_loaded_projects() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_mixed_workspace(tmp.path());
    let api = make_api(tmp.path());

    let listed = listed_names(&api, ProjectListRequest::default()).await;

    let loaded = omni_context::Context::new(
        RealSys,
        "development",
        tmp.path(),
        false,
        "workspace.omni.yaml",
        None,
        &TracingConfig::disabled(),
    )
    .expect("context creation failed")
    .into_loaded()
    .await
    .expect("context loading failed");
    let mut runnable = loaded
        .projects()
        .iter()
        .map(|p| p.name.clone())
        .collect::<Vec<_>>();
    runnable.sort();

    assert_eq!(listed, runnable);
}

#[tokio::test]
async fn project_config_alpha() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_workspace(tmp.path());
    let api = make_api(tmp.path());

    let resp = api
        .project_config(ProjectSelector::Name("alpha".to_string()))
        .await
        .expect("project config");
    assert_eq!(resp.config.name, "alpha");
    assert!(resp.warnings.is_empty());
}

#[tokio::test]
async fn project_config_missing_returns_err() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_workspace(tmp.path());
    let api = make_api(tmp.path());

    let result = api
        .project_config(ProjectSelector::Name("does_not_exist".to_string()))
        .await;
    assert!(result.is_err(), "should error for unknown project");
}

fn write_file(root: &Path, path: &str, contents: &str) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

fn by_name(name: &str) -> ProjectSelector {
    ProjectSelector::Name(name.to_string())
}

fn by_path(root: &Path, path: &str) -> ProjectSelector {
    // Deliberately not canonicalized: the CLI joins the raw current dir, so
    // selection must tolerate a non-canonical (e.g. non-`\\?\`) path.
    ProjectSelector::Path(root.join(path))
}

fn config_file(resp: &ProjectConfigResponse, root: &Path) -> PathBuf {
    assert_eq!(
        resp.dir.path().unwrap(),
        resp.file.as_deref().unwrap().parent().unwrap(),
        "the project root is the concrete config's directory"
    );
    resp.file
        .as_deref()
        .unwrap()
        .strip_prefix(std::fs::canonicalize(root).unwrap())
        .unwrap()
        .to_path_buf()
}

#[tokio::test]
async fn project_config_prefers_runnable_over_same_named_template() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_mixed_workspace(tmp.path());
    write_file(
        tmp.path(),
        "apps/a-app-tpl/project.omni.yaml",
        "name: app\nbase: true\n",
    );
    let api = make_api(tmp.path());

    let resp = api.project_config(by_name("app")).await.expect("config");

    assert_eq!(
        config_file(&resp, tmp.path()),
        Path::new("apps/app/project.omni.yaml")
    );
    assert!(resp.warnings.is_empty(), "{:?}", resp.warnings);
}

#[tokio::test]
async fn project_config_rejects_duplicate_runnable_name() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_mixed_workspace(tmp.path());
    write_file(tmp.path(), "apps/app2/project.omni.yaml", "name: app\n");
    let api = make_api(tmp.path());

    let message = api
        .project_config(by_name("app"))
        .await
        .expect_err("duplicate runnable names must be rejected")
        .to_string();

    assert!(message.contains("duplicate project name"), "{message}");
    assert!(message.contains("apps/app/project.omni.yaml"), "{message}");
    assert!(message.contains("apps/app2/project.omni.yaml"), "{message}");
    assert!(message.contains("--path"), "{message}");

    let lib = api
        .project_config(by_name("lib"))
        .await
        .expect("an unrelated name is unaffected");
    assert_eq!(lib.config.name, "lib");
}

#[tokio::test]
async fn project_config_picks_first_template_by_path_with_warning() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_mixed_workspace(tmp.path());
    write_file(
        tmp.path(),
        "apps/b-tpl/project.omni.yaml",
        "name: tpl\nbase: true\n",
    );
    let api = make_api(tmp.path());

    let resp = api.project_config(by_name("tpl")).await.expect("config");

    assert_eq!(
        config_file(&resp, tmp.path()),
        Path::new("apps/b-tpl/project.omni.yaml")
    );
    assert_eq!(resp.warnings.len(), 1, "{:?}", resp.warnings);
    assert!(resp.warnings[0].contains("apps/tpl/project.omni.yaml"));
    assert!(resp.warnings[0].contains("--path"));
}

#[tokio::test]
async fn project_config_selects_by_path() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_mixed_workspace(tmp.path());
    write_file(
        tmp.path(),
        "apps/b-tpl/project.omni.yaml",
        "name: tpl\nbase: true\n",
    );
    write_file(
        tmp.path(),
        "apps/a-app-tpl/project.omni.yaml",
        "name: app\nbase: true\n",
    );
    let api = make_api(tmp.path());

    for path in [
        "apps/b-tpl/project.omni.yaml",
        "apps/tpl/project.omni.yaml",
        "apps/a-app-tpl/project.omni.yaml",
        "shared/common.omni.yaml",
    ] {
        let resp = api
            .project_config(by_path(tmp.path(), path))
            .await
            .unwrap_or_else(|e| panic!("{path}: {e}"));
        assert_eq!(config_file(&resp, tmp.path()), Path::new(path));
        assert!(resp.warnings.is_empty());
    }

    let resp = api
        .project_config(by_path(
            tmp.path(),
            "apps/lib/../tpl/./project.omni.yaml",
        ))
        .await
        .expect("a path with . and .. segments must match");
    assert_eq!(
        config_file(&resp, tmp.path()),
        Path::new("apps/tpl/project.omni.yaml")
    );
}

#[tokio::test]
async fn project_config_rejects_path_that_is_not_loaded() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_mixed_workspace(tmp.path());
    write_file(tmp.path(), "stray.omni.yaml", "name: stray\n");
    let api = make_api(tmp.path());

    let message = api
        .project_config(by_path(tmp.path(), "stray.omni.yaml"))
        .await
        .expect_err("a file that is not loaded must be rejected")
        .to_string();

    assert!(
        message.contains("no loaded project configuration"),
        "{message}"
    );
}

// ── hash ──────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn hash_workspace_returns_non_empty_string() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_workspace(tmp.path());
    let api = make_api(tmp.path());

    let resp = api.hash_workspace().await.expect("workspace hash");
    assert!(!resp.hash.is_empty(), "workspace hash should be non-empty");
}

#[tokio::test]
async fn hash_project_returns_non_empty_string() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_workspace(tmp.path());
    let api = make_api(tmp.path());

    let resp = api
        .hash_project("alpha", &[], &[])
        .await
        .expect("project hash");
    assert!(!resp.hash.is_empty(), "project hash should be non-empty");
}

// ── env ───────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn env_all_returns_ok() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_workspace(tmp.path());
    let api = make_api(tmp.path());

    let resp = api
        .get_env(EnvRequest { key: None })
        .await
        .expect("get all env");
    let _ = resp.vars;
}

#[tokio::test]
async fn env_get_specific_key_filters_result() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_workspace(tmp.path());
    let api = make_api(tmp.path());

    let all = api
        .get_env(EnvRequest { key: None })
        .await
        .expect("get all env");
    if let Some(key) = all.vars.keys().next().cloned() {
        let specific = api
            .get_env(EnvRequest {
                key: Some(key.clone()),
            })
            .await
            .expect("get specific key");
        assert_eq!(specific.vars.len(), 1);
        assert!(specific.vars.contains_key(&key));
    }
}

#[tokio::test]
async fn env_get_missing_key_returns_empty_map() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_workspace(tmp.path());
    let api = make_api(tmp.path());

    let resp = api
        .get_env(EnvRequest {
            key: Some("DOES_NOT_EXIST_XYZ".into()),
        })
        .await
        .expect("get missing key");
    assert!(resp.vars.is_empty());
}

// ── cache dir ─────────────────────────────────────────────────────────────────

#[tokio::test]
async fn cache_dir_is_inside_workspace() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_workspace(tmp.path());
    let api = make_api(tmp.path());

    let dir = api.cache_dir().await;
    let canonical_tmp = tmp.path().canonicalize().unwrap();
    assert!(
        dir.starts_with(&canonical_tmp),
        "cache_dir {dir:?} should be inside workspace {canonical_tmp:?}"
    );
}

// ── generator inspect helpers ─────────────────────────────────────────────────

/// Write a minimal generator named `gen_name` with a boolean and a string
/// input into a `generators/` subdirectory of `workspace_dir`.
fn write_generator(workspace_dir: &Path, gen_name: &str) {
    let gen_dir = workspace_dir.join("generators").join(gen_name);
    std::fs::create_dir_all(&gen_dir).unwrap();
    std::fs::write(
        gen_dir.join("generator.omni.yaml"),
        format!(
            r#"
name: {gen_name}
inputs:
  - type: boolean
    name: flag
    message: "Enable?"
  - type: string
    name: proj_name
    message: "Project name"
actions: []
"#
        ),
    )
    .unwrap();
}

/// Build a workspace + generator and return an `OmniApi` for it.
fn make_api_with_generator(
    workspace_dir: &Path,
    gen_name: &str,
) -> OmniApi<RealSys, NoopSubscriber> {
    write_workspace(workspace_dir);
    // Register the generators directory in the workspace config.
    std::fs::write(
        workspace_dir.join("workspace.omni.yaml"),
        "projects:\n  - \"projects/**\"\ngenerators:\n  - source: local\n    path: \"generators/**\"\n",
    )
    .unwrap();
    write_generator(workspace_dir, gen_name);
    make_api(workspace_dir)
}

// ── generator inspect ────────────────────────────────────────────────────────────

#[tokio::test]
async fn inspect_widget_view_infers_confirm_and_text_kinds() {
    let tmp = tempfile::TempDir::new().unwrap();
    let api = make_api_with_generator(tmp.path(), "my-gen");

    let resp = api
        .generator_inspect("my-gen", omni_api::InspectViewKind::Widget)
        .await
        .expect("inspect should succeed");

    let omni_api::GeneratorInspectResponse::Widget(node) = resp else {
        panic!("expected Widget response");
    };
    assert_eq!(node.name, "my-gen");
    assert_eq!(node.inputs.len(), 2);

    let flag = node.inputs.iter().find(|i| i.name == "flag").unwrap();
    assert!(
        matches!(flag.kind, omni_api::GeneratorInputKind::Confirm),
        "boolean should infer Confirm, got {:?}",
        flag.kind
    );

    let name_input =
        node.inputs.iter().find(|i| i.name == "proj_name").unwrap();
    assert!(
        matches!(name_input.kind, omni_api::GeneratorInputKind::Text),
        "string without allowed should infer Text, got {:?}",
        name_input.kind
    );
}

#[tokio::test]
async fn inspect_data_view_strips_presentation_extras() {
    let tmp = tempfile::TempDir::new().unwrap();
    let api = make_api_with_generator(tmp.path(), "my-gen");

    let resp = api
        .generator_inspect("my-gen", omni_api::InspectViewKind::Data)
        .await
        .expect("inspect should succeed");

    let omni_api::GeneratorInspectResponse::Data(node) = resp else {
        panic!("expected Data response");
    };
    assert_eq!(node.name, "my-gen");
    assert_eq!(node.inputs.len(), 2);

    // Data view returns Input<()>; verify kinds match source types.
    let kinds: Vec<String> = node
        .inputs
        .iter()
        .map(|i| format!("{:?}", i.kind()))
        .collect();
    assert!(kinds.contains(&"Boolean".to_string()), "kinds: {kinds:?}");
    assert!(kinds.contains(&"String".to_string()), "kinds: {kinds:?}");

    // Data view must not leak presentation extras (message, remember).
    let json = serde_json::to_string(&node).expect("should serialize");
    assert!(!json.contains("\"message\""), "message leaked: {json}");
    assert!(!json.contains("remember"), "remember leaked: {json}");
}

#[tokio::test]
async fn inspect_widget_view_sets_has_dynamic_default() {
    let tmp = tempfile::TempDir::new().unwrap();
    // Write workspace config referencing a generators directory.
    write_workspace(tmp.path());
    std::fs::write(
        tmp.path().join("workspace.omni.yaml"),
        "projects:\n  - \"projects/**\"\ngenerators:\n  - source: local\n    path: \"generators/**\"\n",
    )
    .unwrap();
    // Write a generator with a boolean that has default but no static
    // default, and an integer that has only a static default.
    let gen_dir = tmp.path().join("generators").join("dyndefault");
    std::fs::create_dir_all(&gen_dir).unwrap();
    std::fs::write(
        gen_dir.join("generator.omni.yaml"),
        r#"
name: dyndefault
inputs:
  - type: boolean
    name: use_ssl
    message: Enable SSL?
    default: "{{ env == 'prod' }}"
  - type: integer
    name: port
    message: Port?
    default: 8080
actions: []
"#,
    )
    .unwrap();
    let api = make_api(tmp.path());

    let resp = api
        .generator_inspect("dyndefault", omni_api::InspectViewKind::Widget)
        .await
        .unwrap();
    let omni_api::GeneratorInspectResponse::Widget(node) = resp else {
        panic!("expected Widget response");
    };

    // use_ssl: has default_expr, no static default → has_dynamic_default=true, required=false
    let use_ssl = node.inputs.iter().find(|i| i.name == "use_ssl").unwrap();
    assert!(
        use_ssl.has_dynamic_default,
        "expected has_dynamic_default=true"
    );
    assert!(!use_ssl.required, "expected required=false");
    assert!(use_ssl.default.is_none(), "expected no static default");

    // port: has static default=8080 → has_dynamic_default=false, required=false
    let port = node.inputs.iter().find(|i| i.name == "port").unwrap();
    assert!(!port.has_dynamic_default);
    assert!(!port.required);
}

#[tokio::test]
async fn inspect_missing_generator_returns_err() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_workspace(tmp.path());
    let api = make_api(tmp.path());

    let result = api
        .generator_inspect("nonexistent", omni_api::InspectViewKind::Widget)
        .await;
    assert!(result.is_err(), "should error for unknown generator");
}

// ── generator run: session save and gating ───────────────────────────────────

fn empty_inputs() -> Arc<dyn omni_input_provider::InputProvider<Generator>> {
    Arc::new(omni_input_provider::scripted::ScriptedInputProvider::new(
        std::iter::empty::<(String, String)>(),
    ))
}

fn run_request(
    output_dir: PathBuf,
    input_values: maps::UnorderedMap<String, value_bag::OwnedValueBag>,
) -> omni_api::GeneratorRunRequest {
    let mut target = maps::UnorderedMap::default();
    target.insert("out".to_string(), OmniPath::new("generated.txt"));
    run_request_named("my-gen", output_dir, target, input_values)
}

fn run_request_named(
    name: &str,
    output_dir: PathBuf,
    target: maps::UnorderedMap<String, OmniPath>,
    input_values: maps::UnorderedMap<String, value_bag::OwnedValueBag>,
) -> omni_api::GeneratorRunRequest {
    omni_api::GeneratorRunRequest {
        name: Some(name.to_string()),
        output_dir,
        project: None,
        target,
        dry_run: false,
        overwrite: None,
        save_session: Some(true),
        ignore_session: None,
        inherit_session: None,
        input_values,
        use_defaults: false,
        input_provider: empty_inputs(),
        max_depth: None,
        redact: omni_configurations::RedactOverrides::default(),
    }
}

fn saved_inputs() -> maps::UnorderedMap<String, value_bag::OwnedValueBag> {
    let mut inputs = maps::UnorderedMap::default();
    inputs.insert(
        "flag".to_string(),
        value_bag::ValueBag::capture_serde1(&true).to_owned(),
    );
    inputs.insert(
        "proj_name".to_string(),
        value_bag::ValueBag::capture_serde1(&"widget").to_owned(),
    );
    inputs
}

#[tokio::test]
async fn generator_run_saves_a_current_session_with_its_chain_sidecar() {
    let tmp = tempfile::TempDir::new().unwrap();
    let api = make_api_with_generator(tmp.path(), "my-gen");
    let session_path = tmp.path().join(".omni/generator.json");

    let response = api
        .generator_run(run_request(tmp.path().to_path_buf(), saved_inputs()))
        .await
        .expect("the run should succeed");

    assert!(response.session_saved, "the session should be saved");
    let bytes = std::fs::read(&session_path).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.contains(r#""version": "1.0.0""#), "{text}");
    assert_eq!(
        std::fs::read(omni_generator::migration::chain_path_for(&session_path))
            .unwrap(),
        omni_generator::migration::chain_bytes()
    );
}

#[tokio::test]
async fn generator_run_refuses_an_unknown_session_version_without_writing() {
    let tmp = tempfile::TempDir::new().unwrap();
    let api = make_api_with_generator(tmp.path(), "my-gen");
    let session_path = tmp.path().join(".omni/generator.json");
    std::fs::create_dir_all(session_path.parent().unwrap()).unwrap();
    std::fs::write(
        &session_path,
        br#"{ "version": "2.0.0", "generators": {} }"#,
    )
    .unwrap();
    let before = std::fs::read(&session_path).unwrap();

    // Valid inputs so the run cannot fail while prompting instead.
    let error = api
        .generator_run(run_request(tmp.path().to_path_buf(), saved_inputs()))
        .await
        .expect_err("an unknown newer version must fail the run");

    let message = format!("{error:#}");
    assert!(
        message.contains("2.0.0"),
        "the error should name the unsupported version: {message}"
    );
    assert_eq!(
        std::fs::read(&session_path).unwrap(),
        before,
        "the unknown-version session must not be overwritten"
    );
    assert!(
        !omni_generator::migration::chain_path_for(&session_path).exists(),
        "a refused run writes no chain sidecar"
    );
}

#[tokio::test]
async fn generator_run_skips_session_gating_when_ignored_and_saving_disabled() {
    let tmp = tempfile::TempDir::new().unwrap();
    let api = make_api_with_generator(tmp.path(), "my-gen");
    let session_path = tmp.path().join(".omni/generator.json");
    let chain_path = omni_generator::migration::chain_path_for(&session_path);
    std::fs::create_dir_all(session_path.parent().unwrap()).unwrap();
    std::fs::write(&chain_path, b"source-pins\n").unwrap();

    let mut req = run_request(tmp.path().to_path_buf(), saved_inputs());
    req.ignore_session = Some(true);
    req.save_session = Some(false);

    let response = api.generator_run(req).await.expect(
        "a run that neither restores nor saves must not read the session",
    );

    assert!(!response.session_saved);
    assert!(
        !session_path.exists(),
        "the disabled save must not create a session"
    );
    assert_eq!(
        std::fs::read(&chain_path).unwrap(),
        b"source-pins\n",
        "the ignored sidecar is left untouched"
    );
}

fn make_api_with_empty_generator(
    workspace_dir: &Path,
) -> OmniApi<RealSys, NoopSubscriber> {
    write_workspace(workspace_dir);
    std::fs::write(
        workspace_dir.join("workspace.omni.yaml"),
        "projects:\n  - \"projects/**\"\ngenerators:\n  - source: local\n    path: \"generators/**\"\n",
    )
    .unwrap();
    let gen_dir = workspace_dir.join("generators/empty-gen");
    std::fs::create_dir_all(&gen_dir).unwrap();
    std::fs::write(
        gen_dir.join("generator.omni.yaml"),
        "name: empty-gen\ninputs: []\nactions: []\n",
    )
    .unwrap();
    make_api(workspace_dir)
}

#[tokio::test]
async fn generator_run_repairs_a_missing_chain_sidecar_when_unchanged() {
    let tmp = tempfile::TempDir::new().unwrap();
    let api = make_api_with_generator(tmp.path(), "my-gen");
    let session_path = tmp.path().join(".omni/generator.json");
    let chain_path = omni_generator::migration::chain_path_for(&session_path);

    api.generator_run(run_request(tmp.path().to_path_buf(), saved_inputs()))
        .await
        .expect("the first run should save the session");
    let before = std::fs::read(&session_path).unwrap();
    std::fs::remove_file(&chain_path).unwrap();

    // The delta matches the existing document, so this run exercises the
    // maintenance path rather than a document write.
    let response = api
        .generator_run(run_request(tmp.path().to_path_buf(), saved_inputs()))
        .await
        .expect("the unchanged run should succeed");

    assert!(
        !response.session_saved,
        "an unchanged session is not rewritten"
    );
    assert_eq!(
        std::fs::read(&session_path).unwrap(),
        before,
        "only the sidecar is repaired"
    );
    assert_eq!(
        std::fs::read(&chain_path).unwrap(),
        omni_generator::migration::chain_bytes()
    );
}

#[tokio::test]
async fn generator_run_cleans_a_stale_chain_sidecar_when_unchanged() {
    let tmp = tempfile::TempDir::new().unwrap();
    let api = make_api_with_empty_generator(tmp.path());
    let session_path = tmp.path().join(".omni/generator.json");
    let chain_path = omni_generator::migration::chain_path_for(&session_path);
    std::fs::create_dir_all(session_path.parent().unwrap()).unwrap();
    std::fs::write(&chain_path, omni_generator::migration::chain_bytes())
        .unwrap();

    let response = api
        .generator_run(run_request_named(
            "empty-gen",
            tmp.path().to_path_buf(),
            maps::UnorderedMap::default(),
            maps::UnorderedMap::default(),
        ))
        .await
        .expect("the unchanged run should succeed");

    assert!(!response.session_saved);
    assert!(!session_path.exists(), "no session is created");
    assert!(!chain_path.exists(), "the stale sidecar is cleaned up");
}

// ── tool list / inspect ────────────────────────────────────────────────

fn make_api_with_tool(
    workspace_dir: &Path,
) -> OmniApi<RealSys, NoopSubscriber> {
    std::fs::write(
        workspace_dir.join("workspace.omni.yaml"),
        "projects:\n  - \"projects/**\"\ntools:\n  - source: local\n    path: \"tools/**\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(workspace_dir.join("projects/alpha")).unwrap();
    std::fs::write(
        workspace_dir.join("projects/alpha/project.omni.yaml"),
        "name: alpha\ntasks:\n  build:\n    exec: echo \"alpha\"\n",
    )
    .unwrap();

    let tool_dir = workspace_dir.join("tools/summarize");
    std::fs::create_dir_all(&tool_dir).unwrap();
    std::fs::write(
        tool_dir.join("tool.omni.yaml"),
        r#"
type: js
name: summarize
description: Summarize a directory
entrypoint: ./index.mjs
inputs:
  - type: string
    name: dir
  - type: string
    name: format
    default: md
    allowed: [md, json]
"#,
    )
    .unwrap();

    make_api(workspace_dir)
}

#[tokio::test]
async fn tool_list_returns_discovered_tools() {
    let tmp = tempfile::TempDir::new().unwrap();
    let api = make_api_with_tool(tmp.path());

    let resp = api.tool_list().await.expect("tool_list should succeed");
    let names: Vec<String> =
        resp.tools.iter().map(|t| t.name.clone()).collect();
    assert_eq!(names, vec!["summarize".to_string()]);
}

#[tokio::test]
async fn tool_inspect_returns_input_schema() {
    let tmp = tempfile::TempDir::new().unwrap();
    let api = make_api_with_tool(tmp.path());

    let resp = api
        .tool_inspect("summarize")
        .await
        .expect("tool_inspect should succeed");
    assert_eq!(resp.name, "summarize");

    let schema = &resp.input_schema;
    assert!(schema.is_object(), "schema should be an object: {schema}");
    let props = schema
        .get("properties")
        .and_then(|p| p.as_object())
        .expect("schema has properties");
    assert!(props.contains_key("dir"), "schema has `dir`: {schema}");
    assert!(
        props.contains_key("format"),
        "schema has `format`: {schema}"
    );
}

#[tokio::test]
async fn tool_inspect_missing_tool_returns_err() {
    let tmp = tempfile::TempDir::new().unwrap();
    let api = make_api_with_tool(tmp.path());

    let result = api.tool_inspect("nonexistent").await;
    assert!(result.is_err(), "should error for unknown tool");
}

// ── projection ──────────────────────────────────────────────────────────

/// Write a workspace with a single local projection source that mirrors
/// `vendor/skills` into `.agents/skills`.
fn write_projection_workspace(dir: &Path) {
    std::fs::write(
        dir.join("workspace.omni.yaml"),
        concat!(
            "projects:\n",
            "  - \"projects/**\"\n",
            "projections:\n",
            "  - source: local\n",
            "    path: ./vendor/skills\n",
            "    id: local-skills\n",
            "    routes:\n",
            "      - strategy: mirror\n",
            "        target: \"@workspace/.agents/skills\"\n",
        ),
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("vendor/skills")).unwrap();
    std::fs::write(dir.join("vendor/skills/rust.md"), b"# rust\n").unwrap();
}

#[tokio::test]
async fn projection_sync_dry_run_plans_without_writing() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_projection_workspace(tmp.path());
    let api = make_api(tmp.path());

    let resp = api
        .projection_sync(omni_api::ProjectionSyncRequest {
            dry_run: true,
            ..Default::default()
        })
        .await
        .expect("dry-run sync");

    assert!(resp.dry_run);
    assert_eq!(resp.planned.len(), 1);
    assert_eq!(resp.planned[0].dest, ".agents/skills/rust.md");
    assert!(resp.applied.is_empty(), "dry-run applies nothing");
    assert!(
        !tmp.path().join(".agents/skills/rust.md").exists(),
        "dry-run must not touch the filesystem"
    );
}

#[tokio::test]
async fn projection_sync_is_idempotent() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_projection_workspace(tmp.path());
    let api = make_api(tmp.path());

    let first = api
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("first sync");
    assert_eq!(first.applied.len(), 1);
    assert!(!first.applied[0].skipped, "first sync creates the link");
    assert!(tmp.path().join(".agents/skills/rust.md").exists());

    let second = api
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("second sync");
    assert_eq!(second.applied.len(), 1);
    assert!(
        second.applied[0].skipped,
        "an unchanged re-sync must be a no-op"
    );
}

/// The ledger lives under the omni dir, next to the other projection state.
fn projection_ledger_path(dir: &Path) -> PathBuf {
    dir.join(".omni/sources/projection/links.json")
}

fn write_ledger(dir: &Path, body: &str) -> PathBuf {
    let path = projection_ledger_path(dir);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, body).unwrap();
    path
}

#[tokio::test]
async fn projection_sync_refuses_a_foreign_chain_marker() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_projection_workspace(tmp.path());
    let api = make_api(tmp.path());
    let body = r#"{"version":"1.0.0","links":[]}"#;
    let path = write_ledger(tmp.path(), body);
    std::fs::write(path.with_file_name("links.json.chain"), b"source-pins\n")
        .unwrap();

    let error = api
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect_err("a foreign chain marker must be refused");
    assert!(
        error.to_string().contains("could not be read"),
        "unexpected error: {error}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
}

#[tokio::test]
async fn projection_sync_writes_the_ledger_chain_sidecar() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_projection_workspace(tmp.path());
    let api = make_api(tmp.path());

    api.projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("sync");

    let chain =
        projection_ledger_path(tmp.path()).with_file_name("links.json.chain");
    assert_eq!(
        std::fs::read(&chain).unwrap(),
        b"projection-ledger\n",
        "a normal save records the ledger chain"
    );
}

#[tokio::test]
async fn projection_unlink_refuses_a_ledger_that_is_not_ready() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_projection_workspace(tmp.path());
    let api = make_api(tmp.path());
    api.projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("sync");
    assert!(tmp.path().join(".agents/skills/rust.md").exists());

    let body = r#"{"version":"2.0.0","links":[]}"#;
    let path = write_ledger(tmp.path(), body);
    let error = api
        .projection_unlink(omni_api::ProjectionUnlinkRequest {
            id: "local-skills".to_string(),
            backup_handling: None,
        })
        .await
        .expect_err("teardown must refuse a non-ready ledger");
    assert!(
        error.to_string().contains("could not be read or parsed"),
        "unexpected error: {error}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
    assert!(
        tmp.path().join(".agents/skills/rust.md").exists(),
        "no link may be torn down without an interpretable ledger"
    );
}

#[tokio::test]
async fn projection_status_reports_ok_after_sync() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_projection_workspace(tmp.path());
    let api = make_api(tmp.path());

    api.projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("sync");

    let status = api
        .projection_status(omni_api::ProjectionStatusRequest { verbose: true })
        .await
        .expect("status");
    assert!(!status.has_problems, "a fresh sync should be all-ok");
    assert_eq!(status.ok, 1);
}

#[tokio::test]
async fn projection_unlink_removes_recorded_links() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_projection_workspace(tmp.path());
    let api = make_api(tmp.path());

    api.projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("sync");
    assert!(tmp.path().join(".agents/skills/rust.md").exists());

    let resp = api
        .projection_unlink(omni_api::ProjectionUnlinkRequest {
            id: "local-skills".to_string(),
            backup_handling: None,
        })
        .await
        .expect("unlink");
    assert_eq!(resp.removed.len(), 1);
    assert!(!tmp.path().join(".agents/skills/rust.md").exists());
}

/// Write a workspace with two local projection sources mirroring into distinct
/// destinations.
fn write_two_source_workspace(dir: &Path) {
    std::fs::write(
        dir.join("workspace.omni.yaml"),
        concat!(
            "projects:\n",
            "  - \"projects/**\"\n",
            "projections:\n",
            "  - source: local\n",
            "    path: ./vendor/a\n",
            "    id: skills-a\n",
            "    routes:\n",
            "      - strategy: mirror\n",
            "        target: \"@workspace/.agents/a\"\n",
            "  - source: local\n",
            "    path: ./vendor/b\n",
            "    id: skills-b\n",
            "    routes:\n",
            "      - strategy: mirror\n",
            "        target: \"@workspace/.agents/b\"\n",
        ),
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("vendor/a")).unwrap();
    std::fs::write(dir.join("vendor/a/one.md"), b"# one\n").unwrap();
    std::fs::create_dir_all(dir.join("vendor/b")).unwrap();
    std::fs::write(dir.join("vendor/b/two.md"), b"# two\n").unwrap();
}

/// The same workspace with `skills-b` removed from config.
fn write_single_source_workspace(dir: &Path) {
    std::fs::write(
        dir.join("workspace.omni.yaml"),
        concat!(
            "projects:\n",
            "  - \"projects/**\"\n",
            "projections:\n",
            "  - source: local\n",
            "    path: ./vendor/a\n",
            "    id: skills-a\n",
            "    routes:\n",
            "      - strategy: mirror\n",
            "        target: \"@workspace/.agents/a\"\n",
        ),
    )
    .unwrap();
}

#[tokio::test]
async fn projection_full_sync_reconciles_removed_source() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_two_source_workspace(tmp.path());

    make_api(tmp.path())
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("initial sync");
    assert!(tmp.path().join(".agents/a/one.md").exists());
    assert!(tmp.path().join(".agents/b/two.md").exists());

    write_single_source_workspace(tmp.path());
    let resp = make_api(tmp.path())
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("reconciling sync");

    assert!(
        resp.removed.iter().any(|r| r.ends_with("two.md")),
        "dropped source's dest reported as removed: {:?}",
        resp.removed
    );
    assert!(
        !tmp.path().join(".agents/b/two.md").exists(),
        "dropped source's dest is removed"
    );
    assert!(
        tmp.path().join(".agents/a/one.md").exists(),
        "surviving source is untouched"
    );

    let status = make_api(tmp.path())
        .projection_status(omni_api::ProjectionStatusRequest { verbose: true })
        .await
        .expect("status");
    assert_eq!(status.entries.len(), 1, "ledger holds only the survivor");
    assert_eq!(status.entries[0].source_id, "skills-a");
}

#[tokio::test]
async fn projection_filtered_sync_does_not_reconcile_orphans() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_two_source_workspace(tmp.path());

    make_api(tmp.path())
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("initial sync");

    write_single_source_workspace(tmp.path());
    let resp = make_api(tmp.path())
        .projection_sync(omni_api::ProjectionSyncRequest {
            source: Some("skills-a".to_string()),
            ..Default::default()
        })
        .await
        .expect("filtered sync");

    assert!(
        resp.removed.is_empty(),
        "a filtered run reconciles nothing: {:?}",
        resp.removed
    );
    assert!(
        tmp.path().join(".agents/b/two.md").exists(),
        "orphan survives a filtered run"
    );

    let resp = make_api(tmp.path())
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("later full sync");
    assert!(
        !tmp.path().join(".agents/b/two.md").exists(),
        "a later full sync removes the orphan"
    );
    assert!(resp.removed.iter().any(|r| r.ends_with("two.md")));
}

#[tokio::test]
async fn projection_dry_run_reports_orphans_without_removing() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_two_source_workspace(tmp.path());

    make_api(tmp.path())
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("initial sync");

    write_single_source_workspace(tmp.path());
    let resp = make_api(tmp.path())
        .projection_sync(omni_api::ProjectionSyncRequest {
            dry_run: true,
            ..Default::default()
        })
        .await
        .expect("dry-run sync");

    assert!(
        resp.removed.iter().any(|r| r.ends_with("two.md")),
        "dry-run reports the orphan: {:?}",
        resp.removed
    );
    assert!(
        tmp.path().join(".agents/b/two.md").exists(),
        "dry-run removes nothing"
    );

    let status = make_api(tmp.path())
        .projection_status(omni_api::ProjectionStatusRequest { verbose: true })
        .await
        .expect("status");
    assert_eq!(status.entries.len(), 2, "dry-run leaves the ledger intact");
}

/// A source that ships its own `projection.omni.yaml` and a workspace that omits
/// `routes`, so the owned manifest is inherited.
fn write_owned_projection_workspace(dir: &Path) {
    std::fs::write(
        dir.join("workspace.omni.yaml"),
        concat!(
            "projects:\n",
            "  - \"projects/**\"\n",
            "projections:\n",
            "  - source: local\n",
            "    path: ./vendor/skills\n",
            "    id: local-skills\n",
        ),
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("vendor/skills")).unwrap();
    std::fs::write(dir.join("vendor/skills/rust.md"), b"# rust\n").unwrap();
    std::fs::write(
        dir.join("vendor/skills/projection.omni.yaml"),
        concat!(
            "name: \"@vendor/skills\"\n",
            "routes:\n",
            "  - strategy: mirror\n",
            "    scope: \"*.md\"\n",
            "    target: \"@workspace/.agents/skills\"\n",
        ),
    )
    .unwrap();
}

#[tokio::test]
async fn projection_owned_manifest_is_inherited() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_owned_projection_workspace(tmp.path());
    let api = make_api(tmp.path());

    let resp = api
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("sync with inherited owned routes");
    assert_eq!(resp.applied.len(), 1);
    assert!(tmp.path().join(".agents/skills/rust.md").exists());
}

#[tokio::test]
async fn projection_workspace_routes_override_owned_manifest() {
    let tmp = tempfile::TempDir::new().unwrap();
    // Source ships a manifest targeting `.agents/skills`, but the workspace
    // overrides it to `.other`.
    std::fs::write(
        tmp.path().join("workspace.omni.yaml"),
        concat!(
            "projects:\n",
            "  - \"projects/**\"\n",
            "projections:\n",
            "  - source: local\n",
            "    path: ./vendor/skills\n",
            "    id: local-skills\n",
            "    routes:\n",
            "      - strategy: mirror\n",
            "        scope: \"*.md\"\n",
            "        target: \"@workspace/.other\"\n",
        ),
    )
    .unwrap();
    std::fs::create_dir_all(tmp.path().join("vendor/skills")).unwrap();
    std::fs::write(tmp.path().join("vendor/skills/rust.md"), b"# rust\n")
        .unwrap();
    std::fs::write(
        tmp.path().join("vendor/skills/projection.omni.yaml"),
        "name: \"@vendor/skills\"\nroutes:\n  - strategy: mirror\n    scope: \"*.md\"\n    target: \"@workspace/.agents/skills\"\n",
    )
    .unwrap();

    let api = make_api(tmp.path());
    api.projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("sync with workspace override");

    assert!(
        tmp.path().join(".other/rust.md").exists(),
        "override target used"
    );
    assert!(
        !tmp.path().join(".agents/skills/rust.md").exists(),
        "owned manifest target must be ignored when overridden"
    );
}

#[tokio::test]
async fn projection_empty_routes_is_an_error() {
    let tmp = tempfile::TempDir::new().unwrap();
    std::fs::write(
        tmp.path().join("workspace.omni.yaml"),
        concat!(
            "projects:\n",
            "  - \"projects/**\"\n",
            "projections:\n",
            "  - source: local\n",
            "    path: ./vendor/skills\n",
            "    id: local-skills\n",
            "    routes: []\n",
        ),
    )
    .unwrap();
    std::fs::create_dir_all(tmp.path().join("vendor/skills")).unwrap();

    let api = make_api(tmp.path());
    let result = api
        .projection_sync(omni_api::ProjectionSyncRequest {
            dry_run: true,
            ..Default::default()
        })
        .await;
    assert!(result.is_err(), "an empty routes list must fail fast");
}

#[tokio::test]
async fn projection_no_routes_anywhere_is_an_error() {
    let tmp = tempfile::TempDir::new().unwrap();
    std::fs::write(
        tmp.path().join("workspace.omni.yaml"),
        concat!(
            "projects:\n",
            "  - \"projects/**\"\n",
            "projections:\n",
            "  - source: local\n",
            "    path: ./vendor/skills\n",
            "    id: local-skills\n",
        ),
    )
    .unwrap();
    std::fs::create_dir_all(tmp.path().join("vendor/skills")).unwrap();
    std::fs::write(tmp.path().join("vendor/skills/rust.md"), b"# rust\n")
        .unwrap();

    let api = make_api(tmp.path());
    let result = api
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await;
    assert!(
        result.is_err(),
        "a source with no workspace routes and no manifest is an error"
    );
}

#[tokio::test]
async fn projection_pattern_dir_links_directories() {
    let tmp = tempfile::TempDir::new().unwrap();
    std::fs::write(
        tmp.path().join("workspace.omni.yaml"),
        concat!(
            "projects:\n",
            "  - \"projects/**\"\n",
            "projections:\n",
            "  - source: local\n",
            "    path: ./vendor/skills\n",
            "    id: local-skills\n",
            "    routes:\n",
            "      - strategy: pattern\n",
            "        target: \"@workspace/.agents/skills\"\n",
            "        rules:\n",
            "          - match: \"*\"\n",
            "            match_kind: dir\n",
            "            dest: \"@target/{basename}\"\n",
        ),
    )
    .unwrap();
    std::fs::create_dir_all(tmp.path().join("vendor/skills/tdd")).unwrap();
    std::fs::write(tmp.path().join("vendor/skills/tdd/SKILL.md"), b"# tdd\n")
        .unwrap();
    std::fs::create_dir_all(tmp.path().join("vendor/skills/review")).unwrap();
    std::fs::write(
        tmp.path().join("vendor/skills/review/SKILL.md"),
        b"# review\n",
    )
    .unwrap();

    let api = make_api(tmp.path());
    let first = api
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("dir sync");
    assert_eq!(first.applied.len(), 2, "one link per matched directory");
    // The linked directories resolve through to the source content.
    assert_eq!(
        std::fs::read_to_string(tmp.path().join(".agents/skills/tdd/SKILL.md"))
            .unwrap(),
        "# tdd\n"
    );
    assert!(tmp.path().join(".agents/skills/review/SKILL.md").exists());

    let second = api
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("idempotent dir re-sync");
    assert!(
        second.applied.iter().all(|a| a.skipped),
        "an unchanged directory-link re-sync must be a no-op"
    );
}

/// Two local sources that both mirror into `.agents/shared`, so their `x.md`
/// files resolve to one destination. Source `a` also has a non-colliding file.
fn write_colliding_two_source_workspace(dir: &Path) {
    std::fs::write(
        dir.join("workspace.omni.yaml"),
        concat!(
            "projects:\n",
            "  - \"projects/**\"\n",
            "projections:\n",
            "  - source: local\n",
            "    path: ./vendor/a\n",
            "    id: skills-a\n",
            "    routes:\n",
            "      - strategy: mirror\n",
            "        target: \"@workspace/.agents/shared\"\n",
            "  - source: local\n",
            "    path: ./vendor/b\n",
            "    id: skills-b\n",
            "    routes:\n",
            "      - strategy: mirror\n",
            "        target: \"@workspace/.agents/shared\"\n",
        ),
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("vendor/a")).unwrap();
    std::fs::write(dir.join("vendor/a/x.md"), b"# a\n").unwrap();
    std::fs::write(dir.join("vendor/a/only-a.md"), b"# only a\n").unwrap();
    std::fs::create_dir_all(dir.join("vendor/b")).unwrap();
    std::fs::write(dir.join("vendor/b/x.md"), b"# b\n").unwrap();
}

#[tokio::test]
async fn projection_sync_never_overwrites_a_ledger_from_a_newer_omni() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_two_source_workspace(tmp.path());
    let ledger = tmp.path().join(".omni/sources/projection/links.json");
    std::fs::create_dir_all(ledger.parent().unwrap()).unwrap();
    let newer = r#"{"version":"2.0.0","links":[],"tracking":{}}"#;
    std::fs::write(&ledger, newer).unwrap();

    let result = make_api(tmp.path())
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await;

    assert!(result.is_err(), "sync refuses a ledger it cannot interpret");
    assert_eq!(std::fs::read_to_string(&ledger).unwrap(), newer);
}

#[tokio::test]
async fn projection_run_wide_collision_aborts_before_any_write() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_colliding_two_source_workspace(tmp.path());
    let api = make_api(tmp.path());

    let result = api
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await;
    assert!(
        result.is_err(),
        "a cross-source destination collision must abort the run"
    );

    assert!(
        !tmp.path().join(".agents/shared/x.md").exists(),
        "the colliding destination must not be written"
    );
    assert!(
        !tmp.path().join(".agents/shared/only-a.md").exists(),
        "no source is materialized when the whole run aborts"
    );

    let status = api
        .projection_status(omni_api::ProjectionStatusRequest { verbose: true })
        .await
        .expect("status");
    assert!(
        status.entries.is_empty(),
        "an aborted run persists no ledger links"
    );
}

#[tokio::test]
async fn projection_dry_run_reports_collisions_without_writing() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_colliding_two_source_workspace(tmp.path());
    let api = make_api(tmp.path());

    let result = api
        .projection_sync(omni_api::ProjectionSyncRequest {
            dry_run: true,
            ..Default::default()
        })
        .await;
    assert!(
        result.is_err(),
        "a dry run over a conflicting plan reports the conflict"
    );
    assert!(
        !tmp.path().join(".agents/shared/x.md").exists(),
        "a dry run must not touch the filesystem"
    );
}

#[tokio::test]
async fn projection_targeted_source_applies_only_that_source() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_two_source_workspace(tmp.path());
    let api = make_api(tmp.path());

    let resp = api
        .projection_sync(omni_api::ProjectionSyncRequest {
            source: Some("skills-a".to_string()),
            ..Default::default()
        })
        .await
        .expect("targeted sync");

    assert_eq!(resp.applied.len(), 1, "only the targeted source applies");
    assert!(tmp.path().join(".agents/a/one.md").exists());
    assert!(
        !tmp.path().join(".agents/b/two.md").exists(),
        "an untargeted source is left untouched"
    );
}

#[tokio::test]
async fn projection_unknown_source_is_a_hard_error() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_two_source_workspace(tmp.path());

    let result = make_api(tmp.path())
        .projection_sync(omni_api::ProjectionSyncRequest {
            source: Some("does-not-exist".to_string()),
            ..Default::default()
        })
        .await;

    assert!(
        result.is_err(),
        "a --source that matches nothing must be a hard error"
    );
}

/// A workspace source with no routes whose root ships a bundle manifest listing
/// local children.
fn write_local_bundle_workspace(dir: &Path) {
    std::fs::write(
        dir.join("workspace.omni.yaml"),
        concat!(
            "projects:\n",
            "  - \"projects/**\"\n",
            "projections:\n",
            "  - source: local\n",
            "    path: ./bundle\n",
            "    id: org\n",
        ),
    )
    .unwrap();

    std::fs::create_dir_all(dir.join("bundle")).unwrap();
    std::fs::write(
        dir.join("bundle/projection.omni.yaml"),
        concat!(
            "name: \"@vendor/bundle\"\n",
            "sources:\n",
            "  - source: local\n",
            "    path: ./skills\n",
            "    id: skills\n",
            "    routes:\n",
            "      - strategy: mirror\n",
            "        target: \"@workspace/.agents/skills\"\n",
            "  - source: local\n",
            "    path: ./rules\n",
            "    id: rules\n",
            "    routes:\n",
            "      - strategy: mirror\n",
            "        target: \"@workspace/.agents/rules\"\n",
        ),
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("bundle/skills")).unwrap();
    std::fs::write(dir.join("bundle/skills/a.md"), b"# a\n").unwrap();
    std::fs::create_dir_all(dir.join("bundle/rules")).unwrap();
    std::fs::write(dir.join("bundle/rules/b.md"), b"# b\n").unwrap();
}

#[tokio::test]
async fn projection_local_bundle_expands_and_links_every_member() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_local_bundle_workspace(tmp.path());

    let resp = make_api(tmp.path())
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("bundle sync");

    assert!(tmp.path().join(".agents/skills/a.md").exists());
    assert!(tmp.path().join(".agents/rules/b.md").exists());

    // The applied links are recorded under the composed identifiers, and the
    // `::` never leaks onto disk.
    assert!(
        resp.applied.iter().all(|a| !a.dest.contains("::")),
        "the composed id must never reach an on-disk path"
    );

    let status = make_api(tmp.path())
        .projection_status(omni_api::ProjectionStatusRequest::default())
        .await
        .expect("status");
    let ids: std::collections::HashSet<&str> = status
        .entries
        .iter()
        .map(|e| e.source_id.as_str())
        .collect();
    assert!(ids.contains("org::skills"), "ledger keys by composed id");
    assert!(ids.contains("org::rules"), "ledger keys by composed id");
}

#[tokio::test]
async fn projection_unlink_tears_down_a_whole_bundle() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_local_bundle_workspace(tmp.path());

    make_api(tmp.path())
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("bundle sync");

    let resp = make_api(tmp.path())
        .projection_unlink(omni_api::ProjectionUnlinkRequest {
            id: "org".to_string(),
            backup_handling: None,
        })
        .await
        .expect("unlink bundle");

    assert_eq!(
        resp.removed.len(),
        2,
        "both members are torn down by id prefix"
    );
    assert!(!tmp.path().join(".agents/skills/a.md").exists());
    assert!(!tmp.path().join(".agents/rules/b.md").exists());
}

#[tokio::test]
async fn projection_targeted_source_selects_one_bundle_member() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_local_bundle_workspace(tmp.path());

    let resp = make_api(tmp.path())
        .projection_sync(omni_api::ProjectionSyncRequest {
            source: Some("org::skills".to_string()),
            ..Default::default()
        })
        .await
        .expect("targeted member sync");

    assert_eq!(resp.applied.len(), 1, "only the selected member applies");
    assert!(tmp.path().join(".agents/skills/a.md").exists());
    assert!(
        !tmp.path().join(".agents/rules/b.md").exists(),
        "a sibling member is not applied"
    );
}

#[tokio::test]
async fn projection_targeted_update_warns_about_dropped_member() {
    let tmp = tempfile::TempDir::new().unwrap();
    write_local_bundle_workspace(tmp.path());

    // Full sync links both members.
    make_api(tmp.path())
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("initial sync");
    assert!(tmp.path().join(".agents/rules/b.md").exists());

    // Drop `rules` from the bundle manifest.
    std::fs::write(
        tmp.path().join("bundle/projection.omni.yaml"),
        concat!(
            "name: \"@vendor/bundle\"\n",
            "sources:\n",
            "  - source: local\n",
            "    path: ./skills\n",
            "    id: skills\n",
            "    routes:\n",
            "      - strategy: mirror\n",
            "        target: \"@workspace/.agents/skills\"\n",
        ),
    )
    .unwrap();

    // A targeted, update run must warn but leave the dropped member's links.
    let resp = make_api(tmp.path())
        .projection_sync(omni_api::ProjectionSyncRequest {
            source: Some("org".to_string()),
            update: true,
            ..Default::default()
        })
        .await
        .expect("targeted update");

    assert!(
        resp.warnings.iter().any(|w| w.contains("org::rules")),
        "a dropped member is named in a warning: {:?}",
        resp.warnings
    );
    assert!(
        tmp.path().join(".agents/rules/b.md").exists(),
        "a targeted run never removes the dropped member's links"
    );

    // A full sync reconciles the dropped member away.
    make_api(tmp.path())
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("full reconciling sync");
    assert!(!tmp.path().join(".agents/rules/b.md").exists());
}

// ── shared store dedup across subsystems ──────────────────────────────

fn git(cwd: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "omni test")
        .env("GIT_AUTHOR_EMAIL", "omni@example.com")
        .env("GIT_COMMITTER_NAME", "omni test")
        .env("GIT_COMMITTER_EMAIL", "omni@example.com")
        .output()
        .expect("failed to spawn git");
    assert!(
        output.status.success(),
        "git {args:?} failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git_available() -> bool {
    std::process::Command::new("git")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// A source referenced by both `generators:` and `projections:` is fetched once
/// into the shared store; the second subsystem to run is a cache hit that
/// re-clones nothing and leaves the committed lockfile unchanged.
#[tokio::test]
async fn a_source_used_by_two_subsystems_is_fetched_once() {
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }

    // A repo mirrored by a projection and scanned by the generator subsystem.
    let repo = tempfile::TempDir::new().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(repo.path().join("README.md"), b"# shared\n").unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-q", "-m", "initial commit"]);
    let uri = format!("file://{}", repo.path().display());

    let ws = tempfile::TempDir::new().unwrap();
    std::fs::write(
        ws.path().join("workspace.omni.yaml"),
        format!(
            concat!(
                "projects:\n",
                "  - \"projects/**\"\n",
                "generators:\n",
                "  - source: git\n",
                "    uri: {uri}\n",
                "    rev: main\n",
                "projections:\n",
                "  - source: git\n",
                "    uri: {uri}\n",
                "    rev: main\n",
                "    id: shared\n",
                "    routes:\n",
                "      - strategy: mirror\n",
                "        allow_git: true\n",
                "        target: \"@workspace/.agents/shared\"\n",
            ),
            uri = uri
        ),
    )
    .unwrap();

    let lockfile = ws.path().join(".omni/sources/lock.json");
    let store_git = ws.path().join(".omni/sources/store/trees");

    // First subsystem: the generator path materializes and pins the repo.
    make_api(ws.path())
        .generator_list()
        .await
        .expect("gen list");
    let lock_after_generators =
        std::fs::read_to_string(&lockfile).expect("lockfile written");
    let store_dirs_after_generators = count_commit_dirs(&store_git);
    assert_eq!(
        store_dirs_after_generators, 1,
        "exactly one checkout after the generator run"
    );

    // Second subsystem: the projection path resolves the same commit as a cache
    // hit and applies the mirror.
    let sync = make_api(ws.path())
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("projection sync");
    assert!(!sync.applied.is_empty(), "the mirror is applied");
    assert!(ws.path().join(".agents/shared/README.md").exists());

    let lock_after_projections =
        std::fs::read_to_string(&lockfile).expect("lockfile still present");
    assert_eq!(
        lock_after_generators, lock_after_projections,
        "the shared commit must not change between subsystems"
    );
    assert_eq!(
        count_commit_dirs(&store_git),
        1,
        "the second subsystem must not create a second checkout"
    );
}

/// Count `store/trees/<kind>/<slug>/<pin>` directories across every slug.
fn count_commit_dirs(trees: &Path) -> usize {
    fn dirs(path: &Path) -> Vec<std::path::PathBuf> {
        std::fs::read_dir(path)
            .map(|d| {
                d.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect()
            })
            .unwrap_or_default()
    }
    dirs(trees)
        .iter()
        .flat_map(|k| dirs(k))
        .flat_map(|s| dirs(&s))
        .count()
}

/// A git source's own `projection.omni.yaml` is found even when the workspace's
/// ignore files hide the source store, as `omni ignore sync` makes them do. The
/// workspace's ignore rules must not apply inside a fetched source.
#[tokio::test]
async fn projection_git_owned_manifest_is_found_under_ignored_store() {
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }

    let repo = tempfile::TempDir::new().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(repo.path().join("rust.md"), b"# rust\n").unwrap();
    std::fs::write(
        repo.path().join("projection.omni.yaml"),
        concat!(
            "name: \"@vendor/skills\"\n",
            "routes:\n",
            "  - strategy: mirror\n",
            "    scope: \"*.md\"\n",
            "    target: \"@workspace/.agents/skills\"\n",
        ),
    )
    .unwrap();
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-q", "-m", "initial commit"]);
    let uri = format!("file://{}", repo.path().display());

    let ws = tempfile::TempDir::new().unwrap();
    std::fs::write(
        ws.path().join("workspace.omni.yaml"),
        format!(
            concat!(
                "projects:\n",
                "  - \"projects/**\"\n",
                "projections:\n",
                "  - source: git\n",
                "    uri: {uri}\n",
                "    rev: main\n",
                "    id: vendor-skills\n",
            ),
            uri = uri
        ),
    )
    .unwrap();
    for ignore_file in [".omniignore", ".ignore"] {
        std::fs::write(
            ws.path().join(ignore_file),
            concat!("/.omni/sources/**\n", "!/.omni/sources/lock.json\n",),
        )
        .unwrap();
    }

    let resp = make_api(ws.path())
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("sync with the source's owned routes");
    assert_eq!(resp.applied.len(), 1);
    assert!(ws.path().join(".agents/skills/rust.md").exists());
}

// ── fetched sources under an ignored source store ────────────────────────────
//
// `omni ignore sync` writes `/.omni/sources/**` into the workspace's ignore
// files, and fetched sources live under it. Workspace ignore rules must never
// apply inside a fetched source, so each subsystem still discovers the source's
// own manifests. A source is local only if reached from the workspace alone.

/// A one-commit git repo holding `files`; returns its `file://` URI.
fn git_repo_with(files: &[(&str, &str)]) -> (tempfile::TempDir, String) {
    let repo = tempfile::TempDir::new().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    for (name, content) in files {
        write_file(repo.path(), name, content);
    }
    git(repo.path(), &["add", "."]);
    git(repo.path(), &["commit", "-q", "-m", "initial commit"]);
    let uri = format!("file://{}", repo.path().display());
    (repo, uri)
}

/// A workspace with `workspace.omni.yaml` = `config` and the ignore files that
/// `omni ignore sync` writes for the source store.
fn workspace_with_ignored_store(config: &str) -> tempfile::TempDir {
    let ws = tempfile::TempDir::new().unwrap();
    std::fs::write(ws.path().join("workspace.omni.yaml"), config).unwrap();
    for ignore_file in [".omniignore", ".ignore"] {
        std::fs::write(
            ws.path().join(ignore_file),
            "/.omni/sources/**\n!/.omni/sources/lock.json\n",
        )
        .unwrap();
    }
    ws
}

const GENERATOR_MANIFEST: &str =
    "name: remote-gen\ndescription: from a fetched source\n";
const TOOL_MANIFEST: &str =
    "type: js\nname: remote-tool\nentrypoint: ./index.mjs\n";

#[tokio::test]
async fn git_source_generators_and_tools_are_found_under_an_ignored_store() {
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }
    let (_repo, uri) = git_repo_with(&[
        ("generator.omni.yaml", GENERATOR_MANIFEST),
        ("tool.omni.yaml", TOOL_MANIFEST),
    ]);
    let ws = workspace_with_ignored_store(&format!(
        "projects:\n  - \"projects/**\"\ngenerators:\n  - source: git\n    uri: {uri}\n    rev: main\ntools:\n  - source: git\n    uri: {uri}\n    rev: main\n"
    ));

    let generators = make_api(ws.path()).generator_list().await.unwrap();
    assert!(
        generators.generators.iter().any(|g| g.name == "remote-gen"),
        "generator found: {:?}",
        generators
            .generators
            .iter()
            .map(|g| &g.name)
            .collect::<Vec<_>>()
    );
    let tools = make_api(ws.path()).tool_list().await.unwrap();
    assert!(tools.tools.iter().any(|t| t.name == "remote-tool"));
}

#[tokio::test]
async fn git_pack_local_paths_are_found_under_an_ignored_store() {
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }
    // The pack contributes by `local` path, and its child pack nests further.
    let (_repo, uri) = git_repo_with(&[
        (
            "pack.omni.yaml",
            "name: \"@org/kit\"\ngenerators:\n  - source: local\n    path: \"gens/**\"\npacks:\n  - source: local\n    path: ./inner\n    id: inner\n",
        ),
        ("gens/g/generator.omni.yaml", GENERATOR_MANIFEST),
        (
            "inner/pack.omni.yaml",
            "name: \"@org/inner\"\ntools:\n  - source: local\n    path: \"tools/**\"\n",
        ),
        ("inner/tools/t/tool.omni.yaml", TOOL_MANIFEST),
    ]);
    let ws = workspace_with_ignored_store(&format!(
        "projects:\n  - \"projects/**\"\npacks:\n  - source: git\n    uri: {uri}\n    rev: main\n    id: kit\n"
    ));

    let generators = make_api(ws.path()).generator_list().await.unwrap();
    assert!(
        generators
            .generators
            .iter()
            .any(|g| g.name.ends_with("remote-gen")),
        "pack generator found: {:?}",
        generators
            .generators
            .iter()
            .map(|g| &g.name)
            .collect::<Vec<_>>()
    );
    let tools = make_api(ws.path()).tool_list().await.unwrap();
    assert!(
        tools.tools.iter().any(|t| t.name.ends_with("remote-tool")),
        "nested pack tool found: {:?}",
        tools.tools.iter().map(|t| &t.name).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn git_pack_projection_is_found_under_an_ignored_store() {
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }
    // The pack's projection ships its own routes; the workspace declares none.
    let (_repo, uri) = git_repo_with(&[
        (
            "pack.omni.yaml",
            "name: \"@org/kit\"\nprojections:\n  - source: local\n    path: ./skills\n    id: skills\n",
        ),
        (
            "skills/projection.omni.yaml",
            "name: \"@vendor/skills\"\nroutes:\n  - strategy: mirror\n    scope: \"*.md\"\n    target: \"@workspace/.agents/skills\"\n",
        ),
        ("skills/rust.md", "# rust\n"),
    ]);
    let ws = workspace_with_ignored_store(&format!(
        "projects:\n  - \"projects/**\"\npacks:\n  - source: git\n    uri: {uri}\n    rev: main\n    id: kit\n"
    ));

    make_api(ws.path())
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("sync finds the pack projection's owned manifest");
    assert!(ws.path().join(".agents/skills/rust.md").exists());
}

#[tokio::test]
async fn git_projection_bundle_members_are_found_under_an_ignored_store() {
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }
    // The bundle's local member ships its own routes; no route is declared at
    // the bundle or in the workspace.
    let (_repo, uri) = git_repo_with(&[
        (
            "projection.omni.yaml",
            "name: \"@vendor/bundle\"\nsources:\n  - source: local\n    path: ./skills\n    id: skills\n",
        ),
        (
            "skills/projection.omni.yaml",
            "name: \"@vendor/skills\"\nroutes:\n  - strategy: mirror\n    scope: \"*.md\"\n    target: \"@workspace/.agents/skills\"\n",
        ),
        ("skills/rust.md", "# rust\n"),
    ]);
    let ws = workspace_with_ignored_store(&format!(
        "projects:\n  - \"projects/**\"\nprojections:\n  - source: git\n    uri: {uri}\n    rev: main\n    id: bundle\n"
    ));

    make_api(ws.path())
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect("sync finds the bundle member's owned manifest");
    assert!(ws.path().join(".agents/skills/rust.md").exists());
}

/// Workspace-local sources keep the workspace's ignore rules: the same rule that
/// hides a source's files from walks of the workspace still applies to them.
#[tokio::test]
async fn local_source_manifests_still_honor_workspace_ignores() {
    let ws = workspace_with_ignored_store(
        "projects:\n  - \"projects/**\"\nprojections:\n  - source: local\n    path: ./vendor/skills\n    id: local-skills\n",
    );
    std::fs::write(ws.path().join(".omniignore"), "/vendor/**\n").unwrap();
    write_file(ws.path(), "vendor/skills/rust.md", "# rust\n");
    write_file(
        ws.path(),
        "vendor/skills/projection.omni.yaml",
        "name: \"@vendor/skills\"\nroutes:\n  - strategy: mirror\n    scope: \"*.md\"\n    target: \"@workspace/.agents/skills\"\n",
    );

    let err = make_api(ws.path())
        .projection_sync(omni_api::ProjectionSyncRequest::default())
        .await
        .expect_err(
            "a local source's manifest is hidden by the workspace rule",
        );
    assert!(
        err.to_string().contains("declares no routes"),
        "unexpected error: {err}"
    );
}

#[test]
fn project_config_response_with_root_references_serializes() {
    use config_utils::ListConfig;
    use omni_configurations::{
        ProjectConfiguration, TaskConfiguration, TaskConfigurationMap,
        TaskDependencyConfiguration, TaskReferenceOrigin,
    };
    use omni_path_utils::{ProjectRootId, WorkspacePath};

    let reference = |task: &str| TaskDependencyConfiguration::ProjectRoot {
        project_root: ProjectRootId::new(
            WorkspacePath::parse("packages/shared").unwrap(),
        ),
        task: task.into(),
        origin: TaskReferenceOrigin {
            task: "run".into(),
            file: None,
        },
        plugin: None,
    };
    let mut config: ProjectConfiguration =
        serde_json::from_str(r#"{"name":"alpha"}"#).unwrap();
    config.tasks = TaskConfigurationMap::eager_value(
        [(
            "run".to_string(),
            TaskConfiguration {
                dependencies: ListConfig::append(vec![reference("build")]),
                with: ListConfig::append(vec![reference("watch")]),
                ..Default::default()
            },
        )]
        .into_iter()
        .collect(),
    );
    let resp = ProjectConfigResponse {
        config,
        dir: Default::default(),
        file: None,
        warnings: vec![],
        plugins: None,
    };

    // The `print-config` path.
    for format in [
        omni_file_data_serde::Format::Yaml,
        omni_file_data_serde::Format::Json,
    ] {
        let mut out = Vec::new();
        omni_file_data_serde::to_writer(&mut out, &resp.config, format)
            .expect("print-config output");
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("$internal_project_root"), "{text}");
        assert!(text.contains("packages/shared"), "{text}");
    }

    // The API response path, and the printed form is not accepted back.
    let json = serde_json::to_string(&resp).expect("response");
    assert!(serde_json::from_str::<ProjectConfigResponse>(&json).is_err());
}

// ── task cache inspection ─────────────────────────────────────────────────────

#[tokio::test]
async fn task_cache_inspect_lists_contradiction_without_running_anything() {
    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path();
    std::fs::write(
        root.join("workspace.omni.yaml"),
        "projects:\n  - \"projects/**\"\nenv:\n  vars:\n    PROBE: \"$(touch envmarker)\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("projects/app")).unwrap();
    // `marker` proves nothing ran: either task would create it.
    std::fs::write(
        root.join("projects/app/project.omni.yaml"),
        "name: app\ntasks:\n  gen:\n    exec: touch marker\n    cache:\n      enabled: false\n  build:\n    exec: touch marker\n    dependencies:\n      - gen\n    cache:\n      enabled: true\n  plain:\n    exec: touch marker\n",
    )
    .unwrap();
    let api = make_api(root);

    let resp = api
        .task_cache_inspect(omni_api::TaskRunRequest {
            tasks: vec!["build".into()],
            ..Default::default()
        })
        .await
        .expect("inspect");
    let i = &resp.inspection;

    assert_eq!(i.contradictions.len(), 1);
    let c = &i.contradictions[0];
    assert_eq!(c.dependent, "app#build");
    assert_eq!(c.dependency, "app#gen");
    let file = Some(PathBuf::from("projects/app/project.omni.yaml"));
    assert_eq!(c.dependent_file, file);
    assert_eq!(c.dependency_file, file);
    assert!(i.tasks.iter().any(|t| t.task == "app#build"
        && matches!(
            t.status,
            omni_task_executor::CacheStatus::Demoted { .. }
        )));
    assert!(!root.join("projects/app/marker").exists());
    assert!(
        !root.join("envmarker").exists()
            && !root.join("projects/app/envmarker").exists(),
        "inspection must not evaluate environment command substitutions"
    );

    // F07.5: the winning provenance reaches inspection with a
    // workspace-relative declaring file and the deciding level.
    let build = i.tasks.iter().find(|t| t.task == "app#build").unwrap();
    let provenance = &build.cache_enabled_provenance;
    assert_eq!(provenance.scope.as_deref(), Some("task"));
    assert!(provenance.declared_by.is_none());
    assert_eq!(provenance.file, file);
    assert!(provenance.overridden.is_empty());
    let plain = i.tasks.iter().find(|t| t.task == "app#plain");
    if let Some(plain) = plain {
        assert!(plain.cache_enabled_provenance.file.is_none());
    }
    // Names and paths only: no command text or declared values.
    let wire = serde_json::to_string(i).unwrap();
    assert!(!wire.contains("touch marker"), "{wire}");
    let wire = serde_json::to_value(i).unwrap();
    let build = wire["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["task"] == "app#build")
        .unwrap();
    assert_eq!(build["cache_enabled_provenance"]["scope"], "task");
    let expected_file = serde_json::to_value(
        Path::new("projects").join("app").join("project.omni.yaml"),
    )
    .unwrap();
    assert_eq!(build["cache_enabled_provenance"]["file"], expected_file);
    assert!(
        build["cache_enabled_provenance"]["overridden"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[derive(Default, Clone)]
struct Recorder {
    events: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl omni_messages::NoticeSubscriber for Recorder {
    fn wants_notices(&self) -> bool {
        false
    }
}

impl omni_messages::ExecutionEventSubscriber for Recorder {
    fn wants_task_output_stream(&self) -> bool {
        false
    }
    async fn on_task_started(
        &self,
        _e: omni_messages::execution::events::TaskStartedEvent,
    ) {
        self.events
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    async fn on_execution_plan_ready(
        &self,
        _e: omni_messages::execution::events::ExecutionPlanReadyEvent,
    ) {
        self.events
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl omni_messages::GeneratorEventSubscriber for Recorder {}

fn contradiction_workspace(root: &Path, project: &str, tasks: &str) {
    std::fs::write(
        root.join("workspace.omni.yaml"),
        "projects:\n  - \"projects/**\"\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join(format!("projects/{project}"))).unwrap();
    std::fs::write(
        root.join(format!("projects/{project}/project.omni.yaml")),
        format!("name: {project}\ntasks:\n{tasks}"),
    )
    .unwrap();
}

const CONTRADICTING: &str = "  gen:\n    exec: touch marker\n    cache:\n      enabled: false\n  build:\n    exec: touch marker\n    dependencies:\n      - gen\n    cache:\n      enabled: true\n";

fn count_files(dir: &Path) -> usize {
    walkdir_count(dir)
}

fn walkdir_count(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| {
            let p = e.path();
            if p.is_dir() { walkdir_count(&p) } else { 1 }
        })
        .sum()
}

#[tokio::test]
async fn contradiction_fails_the_plan_before_any_event_task_or_cache_write() {
    use omni_api::{TaskRunFilters, TaskRunRequest};

    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path();
    contradiction_workspace(root, "app", CONTRADICTING);

    for dry_run in [false, true] {
        let ctx = omni_context::Context::new(
            RealSys,
            "development",
            root,
            false,
            "workspace.omni.yaml",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_sources_dir(Some(root.join(".omni/sources/store")))
        .unwrap();
        let cache_dir = ctx.cache_dir();
        let recorder = Recorder::default();
        let api = OmniApi::new_with_sys(ctx, recorder.clone());
        let err = api
            .task_run(TaskRunRequest {
                exact_tasks: vec!["build".into()],
                filters: TaskRunFilters {
                    dry_run,
                    ..Default::default()
                },
                ..Default::default()
            })
            .await
            .expect_err("contradiction must fail the plan");
        let d = omni_diagnostic::find(&err).expect("diagnostic");
        assert_eq!(d.code(), "executor.cache_contradiction");
        let file = Path::new("projects").join("app").join("project.omni.yaml");
        assert_eq!(
            d.details().unwrap()["contradictions"],
            serde_json::json!([format!(
                "app#build ({file}) -> app#gen ({file})",
                file = file.display(),
            )])
        );
        assert_eq!(
            recorder.events.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "no plan-ready or task-started event may fire"
        );
        assert!(!root.join("projects/app/marker").exists());
        assert_eq!(count_files(&cache_dir), 0, "nothing reached the cache");
    }
}

#[tokio::test]
async fn contradiction_check_is_scoped_to_the_selection_and_to_config() {
    use omni_api::TaskRunRequest;

    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path();
    std::fs::write(
        root.join("workspace.omni.yaml"),
        "projects:\n  - \"projects/**\"\n",
    )
    .unwrap();
    for (name, tasks) in [
        ("bad", CONTRADICTING.to_string()),
        ("clean", "  build:\n    exec: echo ok\n".to_string()),
        // Definitely-false conditions make the dependency transparent, in any
        // case or spacing, so there is nothing to contradict.
        (
            "off",
            "  gen:\n    exec: echo gen\n    enabled: \"  FALSE \"\n    cache:\n      enabled: false\n  build:\n    exec: echo ok\n    dependencies:\n      - gen\n    cache:\n      enabled: true\n".to_string(),
        ),
        (
            "no",
            "  gen:\n    exec: echo gen\n    enabled: \"No\"\n    cache:\n      enabled: false\n  build:\n    exec: echo ok\n    dependencies:\n      - gen\n    cache:\n      enabled: true\n".to_string(),
        ),
        // An expression on the dependent side is not evaluated and still counts.
        (
            "expr",
            "  gen:\n    exec: echo gen\n    cache:\n      enabled: false\n  build:\n    exec: echo ok\n    enabled: \"{{ env.NEVER_SET }}\"\n    dependencies:\n      - gen\n    cache:\n      enabled: true\n".to_string(),
        ),
    ] {
        std::fs::create_dir_all(root.join(format!("projects/{name}"))).unwrap();
        std::fs::write(
            root.join(format!("projects/{name}/project.omni.yaml")),
            format!("name: {name}\ntasks:\n{tasks}"),
        )
        .unwrap();
    }

    let run = |project: &'static str| {
        let api = make_api(root);
        async move {
            api.task_run(TaskRunRequest {
                exact_tasks: vec!["build".into()],
                filters: omni_api::TaskRunFilters {
                    project: vec![project.into()],
                    ..Default::default()
                },
                ..Default::default()
            })
            .await
        }
    };

    run("clean")
        .await
        .expect("unrelated contradiction is not judged");
    run("off")
        .await
        .expect("a definitely-false condition is transparent");
    run("no")
        .await
        .expect("a definitely-false condition is transparent");
    for project in ["bad", "expr"] {
        let err = run(project).await.expect_err("contradiction");
        assert_eq!(
            omni_diagnostic::find(&err).unwrap().code(),
            "executor.cache_contradiction"
        );
    }
}

#[tokio::test]
async fn contradiction_ignored_when_dependencies_are_ignored() {
    use omni_api::TaskRunRequest;
    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path();
    contradiction_workspace(root, "app", CONTRADICTING);
    make_api(root)
        .task_run(TaskRunRequest {
            exact_tasks: vec!["build".into()],
            ignore_dependencies: true,
            ..Default::default()
        })
        .await
        .expect("ignored dependency is not judged");
}

#[tokio::test]
async fn cache_confirm_prune_deletes_only_the_previewed_entries() {
    use omni_api::TaskRunRequest;

    let tmp = tempfile::TempDir::new().unwrap();
    let root = tmp.path();
    let write_project = |build: &str, alias_target: &str| {
        contradiction_workspace(
            root,
            "app",
            &format!(
                "  build-native:\n    exec: {build}\n  lint:\n    exec: echo lint\n  compile:\n    alias: {alias_target}\n"
            ),
        );
    };
    let run = |task: &'static str| async move {
        make_api(root)
            .task_run(TaskRunRequest {
                exact_tasks: vec![task.into()],
                ..Default::default()
            })
            .await
            .expect("task run");
    };

    write_project("echo one", "build-native");
    run("build-native").await;
    run("lint").await;

    let api = make_api(root);
    let request = CachePruneRequest {
        task: vec!["build-native".into()],
        dry_run: true,
        ..Default::default()
    };
    let preview = api.cache_prune(request.clone()).await.unwrap();
    assert_eq!(preview.entries.len(), 1);
    let approved = preview.entries[0].entry_dir.clone();
    assert!(approved.exists(), "a dry run deletes nothing");

    // Between preview and confirm: retarget the alias and store a second
    // entry that the same request now also matches.
    write_project("echo two", "lint");
    run("build-native").await;

    let confirmed = api
        .cache_confirm_prune(request, preview.entries)
        .await
        .unwrap();
    assert_eq!(confirmed.entries.len(), 1);
    assert_eq!(confirmed.entries[0].entry_dir, approved);
    assert!(!approved.exists(), "the approved entry is deleted");

    let after = make_api(root)
        .cache_prune(CachePruneRequest {
            dry_run: true,
            ..Default::default()
        })
        .await
        .unwrap();
    let mut left: Vec<_> =
        after.entries.iter().map(|e| e.task_name.as_str()).collect();
    left.sort_unstable();
    assert_eq!(
        left,
        ["build-native", "lint"],
        "the new entry and the retargeted alias's entry survive"
    );
}

fn write_low_limit_plugin_workspace(dir: &Path, plugins: &str) {
    std::fs::create_dir_all(dir.join("projects")).unwrap();
    std::fs::write(
        dir.join("workspace.omni.yaml"),
        format!(
            "projects:\n  - \"projects/**\"\ncontainment:\n  limits:\n    fs:\n      read:\n        max_tracked_inputs: 1\n        max_operations: 1\n        max_file_bytes: 512\n        max_total_bytes: 1024\nplugins:\n{plugins}"
        ),
    )
    .unwrap();
}

#[tokio::test]
async fn empty_builtin_and_disabled_plugins_install_under_low_limits() {
    for plugins in [
        "  []\n",
        "  - source: builtin\n    name: \"@omni/javascript\"\n",
        "  - source: git\n    uri: https://example.com/a.git\n    rev: main\n    enabled: false\n",
    ] {
        let root = tempfile::tempdir().unwrap();
        write_low_limit_plugin_workspace(root.path(), plugins);
        let api = make_api(root.path());
        let response = api
            .remote_sources_install(RemoteSourcesInstallRequest {
                update: false,
                select: SubsystemSelection {
                    plugins: true,
                    ..Default::default()
                },
            })
            .await
            .unwrap();
        assert_eq!(response.subsystems.len(), 1);
        assert_eq!(response.subsystems[0].subsystem, "plugin");
        assert_eq!(response.subsystems[0].materialized, 0);
        assert_eq!(response.subsystems[0].deduplicated, 0);
        let refs =
            std::fs::read(root.path().join(".omni/sources/refs/plugin.json"))
                .unwrap();
        let refs: serde_json::Value = serde_json::from_slice(&refs).unwrap();
        assert_eq!(refs["sources"], serde_json::json!({}));
    }
}

#[tokio::test]
async fn enabled_external_plugins_fail_on_too_small_limits() {
    let root = tempfile::tempdir().unwrap();
    write_low_limit_plugin_workspace(
        root.path(),
        "  - source: local\n    path: ./plugin\n",
    );
    let api = make_api(root.path());
    let error = api
        .remote_sources_install(RemoteSourcesInstallRequest {
            update: false,
            select: SubsystemSelection {
                plugins: true,
                ..Default::default()
            },
        })
        .await
        .unwrap_err();
    assert_eq!(
        omni_diagnostic::find(&error).unwrap().code(),
        "plugin_source.limits_too_small"
    );
}
