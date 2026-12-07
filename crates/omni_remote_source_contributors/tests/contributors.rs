//! Contributor integration tests. They build throwaway local git repositories
//! and materialize them through a real store, so they need a `git` binary on
//! PATH and skip when it is missing.

use std::{path::Path, process::Command, sync::Arc};

use omni_configurations::{
    GitSource, LocalSource, PackSourceConfiguration, PluginSourceConfiguration,
    ProjectionId, ProjectionRoutes, SourceConfig, types::SingleOrMany,
};
use omni_input_view::{
    AuthDecision, AuthError, InputAuthorizer, InputBudget, InputLimits,
    InputView, InputViewOptions, SymlinkPolicy,
};
use omni_path_utils::WorkspacePath;
use omni_remote_source::{
    InstallOptions, RemoteSource, RemoteSourceContributor,
    lease::LeaseSet,
    manager::{
        RemoteSourceManager, StorePruneFilter, config::RemoteSourceConfig,
    },
    refs::RefUpdate,
};
use omni_remote_source_contributors::{
    GeneratorRemoteContributor, MAX_PLUGIN_SOURCES, PluginRemoteContributor,
    PluginSourceLimits, PluginSourceResolver, ProjectionRemoteContributor,
    expand_packs,
};
use system_traits::impls::RealSys;
use tempfile::TempDir;
use url::Url;

#[path = "support/install_leases.rs"]
mod install_leases;

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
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
        String::from_utf8_lossy(&output.stderr),
    );

    String::from_utf8(output.stdout)
        .expect("git output was not utf-8")
        .trim_end()
        .to_string()
}

fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Build a one-commit repo with the given files and return `(dir, url, commit)`.
fn build_repo(files: &[(&str, &str)]) -> (TempDir, Url, String) {
    let src = tempfile::tempdir().expect("source tempdir");
    let path = src.path();

    git(path, &["init", "-q", "-b", "main"]);
    for (name, content) in files {
        let file = path.join(name);
        std::fs::create_dir_all(file.parent().expect("file has a parent"))
            .expect("create parent dirs");
        std::fs::write(file, content).expect("write file");
    }
    git(path, &["add", "."]);
    git(path, &["commit", "-q", "-m", "initial commit"]);

    let commit = git(path, &["rev-parse", "HEAD"]);
    let url = Url::from_directory_path(path).expect("file url");

    (src, url, commit)
}

fn workspace() -> (TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("workspace tempdir");
    let sources_root = dir.path().join(".omni/sources");
    std::fs::create_dir_all(&sources_root).expect("create sources root");
    (dir, sources_root)
}

async fn manager(sources_root: &Path) -> RemoteSourceManager<RealSys> {
    RemoteSourceManager::new(
        RemoteSourceConfig::builder()
            .lockfile_path(sources_root.join("lock.json"))
            .store_root_path(sources_root.join("store"))
            .build(),
        RealSys,
    )
    .await
    .expect("build manager")
}

fn git_source(uri: &Url) -> SourceConfig {
    SourceConfig::Git(GitSource {
        uri: uri.clone(),
        rev: "main".to_string(),
        base: (),
        extra: (),
    })
}

#[tokio::test]
async fn generator_contributor_materializes_git_sources() {
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }

    let (_src, url, commit) = build_repo(&[("gen.omni.yaml", "name: g\n")]);
    let (_ws, sources_root) = workspace();
    let manager = manager(&sources_root).await;

    let contributor = GeneratorRemoteContributor::new(vec![git_source(&url)]);

    let refs = contributor
        .contribute(&manager, &InstallOptions::default(), &LeaseSet::new())
        .await
        .expect("contribute");

    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].pin, commit);
    assert_eq!(
        manager
            .locked_pin(&RemoteSource::Git {
                uri: url.clone(),
                rev: "main".to_string()
            })
            .await,
        Some(commit)
    );
}

/// A generator or tool install materializes through the flat path, which took no
/// lease at all: the checkout was prunable the moment it was fetched. It must be
/// leased into the install's set and stay protected until the set is dropped.
#[tokio::test]
async fn generator_contributor_leases_its_checkouts_into_the_install_set() {
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }

    let (_src, url, _commit) = build_repo(&[("gen.omni.yaml", "name: g\n")]);
    let (_ws, sources_root) = workspace();
    let manager = manager(&sources_root).await;
    let contributor = GeneratorRemoteContributor::new(vec![git_source(&url)]);
    let leases = LeaseSet::new();

    contributor
        .contribute(&manager, &InstallOptions::default(), &leases)
        .await
        .expect("contribute");

    assert_eq!(leases.len(), 1, "the checkout was not leased");
    let all = StorePruneFilter {
        all: true,
        ..Default::default()
    };
    let held = manager.prune_store_report(&all, false).await.unwrap();
    assert_eq!(held.skipped_in_use.len(), 1, "a held checkout was pruned");
    assert!(held.removed.is_empty());

    drop(leases);
    let released = manager.prune_store_report(&all, false).await.unwrap();
    assert_eq!(released.removed.len(), 1, "the released checkout was kept");
}

/// The registration a contributor install writes is read by another
/// workspace's prune: a peer `larger_than` prune keeps the referenced checkout.
/// The existing prunes in this crate use `all`, which never reads references.
#[tokio::test]
async fn a_peer_prune_protects_a_contributors_references() {
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }

    let (_src, url, _commit) = build_repo(&[("gen.omni.yaml", "name: g\n")]);
    let (_ws_b, sources_root) = workspace();
    let store = sources_root.join("store");
    let manager_b = manager(&sources_root).await;
    let contributor = GeneratorRemoteContributor::new(vec![git_source(&url)]);
    let refs = contributor
        .contribute(&manager_b, &InstallOptions::default(), &LeaseSet::new())
        .await
        .expect("contribute");
    manager_b
        .record_refs("generator", &refs)
        .await
        .expect("refs");

    let (ws_a, _) = workspace();
    let a_sources = ws_a.path().join(".omni/sources");
    std::fs::create_dir_all(&a_sources).expect("a sources root");
    let peer = RemoteSourceManager::new(
        RemoteSourceConfig::builder()
            .lockfile_path(a_sources.join("lock.json"))
            .store_root_path(store)
            .build(),
        RealSys,
    )
    .await
    .expect("peer manager");
    let filter = StorePruneFilter {
        larger_than: Some(1),
        ..Default::default()
    };
    let report = peer.prune_store_report(&filter, false).await.unwrap();
    assert_eq!(report.skipped_referenced.len(), 1, "{report:?}");
    assert!(report.removed.is_empty());
}

#[tokio::test]
async fn projection_contributor_recurses_meta_bundles_to_git_children() {
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }

    // A git child that the bundle references.
    let (_child, child_url, child_commit) = build_repo(&[(
        "projection.omni.yaml",
        "name: \"@vendor/child\"\nroutes:\n  - strategy: mirror\n",
    )]);

    // A local bundle inside the workspace whose manifest is a meta bundle
    // pointing at the git child.
    let (ws, sources_root) = workspace();
    let bundle_dir = ws.path().join("bundle");
    std::fs::create_dir_all(&bundle_dir).expect("bundle dir");
    let manifest = format!(
        "name: \"@vendor/bundle\"\nsources:\n  - source: git\n    uri: {}\n    rev: main\n    id: child\n",
        child_url
    );
    std::fs::write(bundle_dir.join("projection.omni.yaml"), manifest)
        .expect("write bundle manifest");

    let manager = manager(&sources_root).await;

    let top = SourceConfig::Local(LocalSource {
        path: SingleOrMany::Single("./bundle".to_string()),
        base: ProjectionRoutes { routes: None },
        extra: ProjectionId {
            id: "b".to_string(),
        },
    });

    let contributor =
        ProjectionRemoteContributor::new(vec![top], ws.path().to_path_buf());

    let refs = contributor
        .contribute(&manager, &InstallOptions::default(), &LeaseSet::new())
        .await
        .expect("contribute");

    assert_eq!(refs.len(), 1, "the git child must be materialized");
    assert_eq!(refs[0].pin, child_commit);
    assert_eq!(
        manager
            .locked_pin(&RemoteSource::Git {
                uri: child_url.clone(),
                rev: "main".to_string()
            })
            .await,
        Some(child_commit)
    );
}

/// Everything a git pack contributes lives in the store checkout, including its
/// local children and the paths it declares as `local`, so none of it may see
/// the workspace's ignore rules.
#[tokio::test]
async fn a_git_pack_and_everything_nested_in_it_is_not_local() {
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }

    let (_src, url, _commit) = build_repo(&[
        (
            "pack.omni.yaml",
            "name: \"@org/kit\"\nprojections:\n  - source: local\n    path: ./skills\n    id: skills\ngenerators:\n  - source: local\n    path: ./gens\npacks:\n  - source: local\n    path: ./inner\n    id: inner\n",
        ),
        (
            "inner/pack.omni.yaml",
            "name: \"@org/inner\"\ntools:\n  - source: local\n    path: ./tools\n",
        ),
    ]);
    let (ws, sources_root) = workspace();
    let manager = manager(&sources_root).await;

    let pack: PackSourceConfiguration = serde_json::from_str(&format!(
        r#"{{"source":"git","uri":"{url}","rev":"main","id":"kit"}}"#
    ))
    .expect("valid pack source");
    let (packs, _refs) =
        expand_packs(&manager, &[pack], ws.path(), false, None)
            .await
            .expect("expand");

    assert_eq!(packs.nodes.len(), 2);
    assert!(
        packs.nodes.iter().all(|n| !n.is_local),
        "the git pack and its local child are both non-local"
    );
    let generators = packs.effective_generator_sources();
    let tools = packs.effective_tool_sources();
    assert_eq!(generators.len(), 1);
    assert_eq!(tools.len(), 1);
    assert!(!generators[0].is_local);
    assert!(!tools[0].is_local);
    assert_eq!(
        packs.non_local_projection_ids(),
        std::collections::HashSet::from(["kit/skills".to_string()]),
        "the pack's projection is matched by its qualified id"
    );
}

/// A git pack and a workspace-local pack can reach the same directory: the
/// local one is configured to point at the git pack's checkout. They share a
/// root but not a way in, so each keeps its own locality, and so do their
/// children.
#[tokio::test]
async fn packs_sharing_a_root_keep_their_own_locality() {
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }

    let (_src, url, _commit) = build_repo(&[
        (
            "pack.omni.yaml",
            "name: \"@org/kit\"\npacks:\n  - source: local\n    path: ./inner\n    id: inner\n",
        ),
        (
            "inner/pack.omni.yaml",
            "name: \"@org/inner\"\ntools:\n  - source: local\n    path: ./tools\n",
        ),
    ]);
    let (ws, sources_root) = workspace();
    let manager = manager(&sources_root).await;

    let git_pack: PackSourceConfiguration = serde_json::from_str(&format!(
        r#"{{"source":"git","uri":"{url}","rev":"main","id":"remote"}}"#
    ))
    .expect("valid pack source");

    // Materialize once to learn where the checkout lives.
    let (first, _refs) = expand_packs(
        &manager,
        std::slice::from_ref(&git_pack),
        ws.path(),
        false,
        None,
    )
    .await
    .expect("expand git pack");
    let checkout = first.nodes[0].root.clone();
    let relative = checkout.strip_prefix(ws.path()).expect("inside workspace");

    let local_pack: PackSourceConfiguration = serde_json::from_str(&format!(
        r#"{{"source":"local","path":"./{}","id":"mirror"}}"#,
        relative.display().to_string().replace('\\', "/")
    ))
    .expect("valid pack source");

    let (packs, _refs) =
        expand_packs(&manager, &[git_pack, local_pack], ws.path(), false, None)
            .await
            .expect("expand both");

    let by_id = |qid: &str| {
        packs
            .nodes
            .iter()
            .find(|n| n.qualified_id == qid)
            .unwrap_or_else(|| panic!("node {qid} expanded"))
    };
    assert_eq!(by_id("remote").root, by_id("mirror").root, "shared root");
    assert!(!by_id("remote").is_local);
    assert!(!by_id("remote::inner").is_local);
    assert!(by_id("mirror").is_local);
    assert!(
        by_id("mirror::inner").is_local,
        "a local child is not tainted by a git entry for the same root"
    );
}

#[tokio::test]
async fn expanded_packs_hold_leases_on_every_git_root_they_read() {
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }
    let (_repo, url, _) = build_repo(&[
        (
            "pack.omni.yaml",
            "name: \"@org/kit\"\npacks:\n  - source: local\n    path: ./inner\n    id: inner\n",
        ),
        (
            "inner/pack.omni.yaml",
            "name: \"@org/inner\"\ntools:\n  - source: local\n    path: ./tools\n",
        ),
    ]);
    let (ws, sources_root) = workspace();
    let manager = manager(&sources_root).await;
    let pack: PackSourceConfiguration = serde_json::from_str(&format!(
        r#"{{"source":"git","uri":"{url}","rev":"main","id":"remote"}}"#
    ))
    .expect("valid pack source");
    let all = StorePruneFilter {
        all: true,
        ..Default::default()
    };

    let (packs, _refs) =
        expand_packs(&manager, &[pack], ws.path(), false, None)
            .await
            .expect("expand");
    let root = packs.nodes[0].root.clone();
    assert!(
        !packs.leases.is_empty(),
        "no lease was taken for the git pack"
    );

    // A runtime caller keeps the expanded packs (or absorbs their leases) while
    // it reads node roots; prune must leave the checkout alone meanwhile.
    let report = manager.prune_store_report(&all, false).await.unwrap();
    assert!(report.removed.is_empty(), "pruned a pack root in use");
    assert_eq!(report.skipped_in_use.len(), 1);
    assert!(root.join("pack.omni.yaml").exists());

    // Moving the leases to a longer-lived set keeps them held after the packs go.
    let kept = omni_remote_source::lease::LeaseSet::new();
    kept.absorb(&packs.leases);
    drop(packs);
    assert_eq!(
        manager
            .prune_store_report(&all, false)
            .await
            .unwrap()
            .skipped_in_use
            .len(),
        1
    );

    drop(kept);
    let removed = manager.prune_store(&all, false).await.unwrap();
    assert_eq!(removed.len(), 1);
    assert!(!root.exists());
}

struct AllowAll;
impl InputAuthorizer for AllowAll {
    fn authorize_read(
        &self,
        _path: &WorkspacePath,
    ) -> Result<AuthDecision, AuthError> {
        Ok(AuthDecision::Allow)
    }
}

fn containment_supported() -> bool {
    let dir = tempfile::tempdir().unwrap();
    InputView::open(
        dir.path(),
        InputViewOptions {
            authorizer: Arc::new(AllowAll),
            limits: InputLimits::default(),
            symlinks: SymlinkPolicy::Reject,
            budget: Some(Arc::new(InputBudget::new(InputLimits::default()))),
        },
    )
    .is_ok()
}

#[cfg(any(target_os = "linux", windows))]
fn plugin_entries(value: serde_json::Value) -> Vec<PluginSourceConfiguration> {
    serde_json::from_value(value).expect("valid plugin entries")
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn plugin_contributor_materializes_enabled_git_sources() {
    if !containment_supported() {
        eprintln!("skipping: containment is unsupported");
        return;
    }
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }

    let (_src, url, commit) = build_repo(&[
        (
            "plugins/frontend/plugin.omni.yaml",
            "name: \"@acme/frontend\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {}\n",
        ),
        ("plugins/frontend/dist/plugin.wasm", "module"),
    ]);
    let (_ws, sources_root) = workspace();
    let manager = manager(&sources_root).await;
    let contributor = PluginRemoteContributor::new(
        plugin_entries(serde_json::json!([{
            "source": "git",
            "uri": url,
            "rev": "main",
            "subdir": "plugins/frontend/"
        }])),
        ".",
        PluginSourceLimits::default(),
    );

    let refs = contributor
        .contribute(&manager, &InstallOptions::default(), &LeaseSet::new())
        .await
        .expect("contribute");

    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].pin, commit);
    assert_eq!(
        manager
            .locked_pin(&RemoteSource::Git {
                uri: url,
                rev: "main".to_string()
            })
            .await,
        Some(commit)
    );
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn plugin_contributor_deduplicates_one_repo_across_subdirs() {
    if !containment_supported() {
        eprintln!("skipping: containment is unsupported");
        return;
    }
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }

    let (_src, url, commit) = build_repo(&[
        (
            "one/plugin.omni.yaml",
            "name: \"@acme/one\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {}\n",
        ),
        ("one/dist/plugin.wasm", "module-one"),
        (
            "two/plugin.omni.yaml",
            "name: \"@acme/two\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {}\n",
        ),
        ("two/dist/plugin.wasm", "module-two"),
    ]);
    let (_ws, sources_root) = workspace();
    let manager = manager(&sources_root).await;
    let contributor = PluginRemoteContributor::new(
        plugin_entries(serde_json::json!([
            {"source": "git", "uri": url, "rev": "main", "subdir": "one"},
            {"source": "git", "uri": url, "rev": "main", "subdir": "two"}
        ])),
        ".",
        PluginSourceLimits::default(),
    );

    let refs = contributor
        .contribute(&manager, &InstallOptions::default(), &LeaseSet::new())
        .await
        .expect("contribute");

    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].pin, commit);
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn plugin_contributor_cap_counts_only_git_sources() {
    if !containment_supported() {
        eprintln!("skipping: containment is unsupported");
        return;
    }
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }

    let (_src, url, commit) = build_repo(&[
        (
            "plugin.omni.yaml",
            "name: \"@acme/cap\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {}\n",
        ),
        ("dist/plugin.wasm", "module"),
    ]);
    let (_ws, sources_root) = workspace();
    let ws = tempfile::tempdir().unwrap();
    let local = ws.path().join("plugin");
    std::fs::create_dir_all(local.join("dist")).unwrap();
    std::fs::write(
        local.join("plugin.omni.yaml"),
        "name: \"@acme/local\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {}\n",
    )
    .unwrap();
    std::fs::write(local.join("dist/plugin.wasm"), b"module").unwrap();
    let manager = manager(&sources_root).await;
    let mut list = Vec::new();
    for index in 0..MAX_PLUGIN_SOURCES {
        list.push(serde_json::json!({
            "source": "builtin",
            "name": format!("@omni/plugin-{index}")
        }));
    }
    list.push(serde_json::json!({
        "source": "local",
        "path": "./plugin"
    }));
    list.push(serde_json::json!({
        "source": "git",
        "uri": url,
        "rev": "main"
    }));
    let contributor = PluginRemoteContributor::new(
        plugin_entries(serde_json::Value::Array(list)),
        ws.path(),
        PluginSourceLimits::default(),
    );

    let refs = contributor
        .contribute(&manager, &InstallOptions::default(), &LeaseSet::new())
        .await
        .expect("contribute");
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].pin, commit);
}

#[cfg(any(target_os = "linux", windows))]
fn plugin_git_entry(url: &Url) -> PluginSourceConfiguration {
    plugin_entries(serde_json::json!([{
        "source": "git",
        "uri": url,
        "rev": "main"
    }]))
    .into_iter()
    .next()
    .unwrap()
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn plugin_contributor_reuses_a_locked_pin_without_the_source() {
    if !containment_supported() {
        eprintln!("skipping: containment is unsupported");
        return;
    }
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }

    let (src, url, commit) = build_repo(&[
        (
            "plugin.omni.yaml",
            "name: \"@acme/reuse\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {}\n",
        ),
        ("dist/plugin.wasm", "module"),
    ]);
    let (_ws, sources_root) = workspace();
    let first_manager = manager(&sources_root).await;
    let contributor = PluginRemoteContributor::new(
        vec![plugin_git_entry(&url)],
        ".",
        PluginSourceLimits::default(),
    );
    let refs = contributor
        .contribute(
            &first_manager,
            &InstallOptions::default(),
            &LeaseSet::new(),
        )
        .await
        .expect("first contribute");
    assert_eq!(refs[0].pin, commit);
    first_manager.persist_pins().await.unwrap();

    drop(src); // the original repository is now unreachable
    let reused_manager = manager(&sources_root).await;
    let contributor = PluginRemoteContributor::new(
        vec![plugin_git_entry(&url)],
        ".",
        PluginSourceLimits::default(),
    );
    let refs = contributor
        .contribute(
            &reused_manager,
            &InstallOptions::default(),
            &LeaseSet::new(),
        )
        .await
        .expect("locked pin is reused");
    assert_eq!(refs[0].pin, commit);
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn plugin_contributor_update_advances_a_mutable_ref() {
    if !containment_supported() {
        eprintln!("skipping: containment is unsupported");
        return;
    }
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }

    let (src, url, first) = build_repo(&[
        (
            "plugin.omni.yaml",
            "name: \"@acme/update\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {}\n",
        ),
        ("dist/plugin.wasm", "module"),
    ]);
    let (_ws, sources_root) = workspace();
    let manager = manager(&sources_root).await;
    let contributor = PluginRemoteContributor::new(
        vec![plugin_git_entry(&url)],
        ".",
        PluginSourceLimits::default(),
    );
    let refs = contributor
        .contribute(&manager, &InstallOptions::default(), &LeaseSet::new())
        .await
        .unwrap();
    assert_eq!(refs[0].pin, first);

    std::fs::write(src.path().join("dist/plugin.wasm"), b"module-v2").unwrap();
    git(src.path(), &["add", "."]);
    git(src.path(), &["commit", "-q", "-m", "second"]);
    let second = git(src.path(), &["rev-parse", "HEAD"]);

    let contributor = PluginRemoteContributor::new(
        vec![plugin_git_entry(&url)],
        ".",
        PluginSourceLimits::default(),
    );
    let refs = contributor
        .contribute(&manager, &InstallOptions::default(), &LeaseSet::new())
        .await
        .unwrap();
    assert_eq!(refs[0].pin, first, "ordinary install must keep the lock");

    let contributor = PluginRemoteContributor::new(
        vec![plugin_git_entry(&url)],
        ".",
        PluginSourceLimits::default(),
    );
    let refs = contributor
        .contribute(
            &manager,
            &InstallOptions { update: true },
            &LeaseSet::new(),
        )
        .await
        .unwrap();
    assert_eq!(refs[0].pin, second, "explicit update advances the pin");
}

#[cfg(any(target_os = "linux", windows))]
#[cfg(unix)]
#[tokio::test]
async fn plugin_contributor_rejects_a_symlinked_subdir() {
    if !containment_supported() {
        eprintln!("skipping: containment is unsupported");
        return;
    }
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }

    let src = tempfile::tempdir().unwrap();
    let path = src.path();
    git(path, &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(path.join("real/dist")).unwrap();
    std::fs::write(
        path.join("real/plugin.omni.yaml"),
        "name: \"@acme/real\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {}\n",
    )
    .unwrap();
    std::fs::write(path.join("real/dist/plugin.wasm"), b"module").unwrap();
    std::fs::create_dir_all(path.join("plugins")).unwrap();
    std::os::unix::fs::symlink("../real", path.join("plugins/frontend"))
        .unwrap();
    git(path, &["add", "."]);
    git(path, &["commit", "-q", "-m", "symlink"]);
    let url = Url::from_directory_path(path).unwrap();

    let (_ws, sources_root) = workspace();
    let manager = manager(&sources_root).await;
    let contributor = PluginRemoteContributor::new(
        plugin_entries(serde_json::json!([{
            "source": "git",
            "uri": url,
            "rev": "main",
            "subdir": "plugins/frontend"
        }])),
        ".",
        PluginSourceLimits::default(),
    );
    let error = contributor
        .contribute(&manager, &InstallOptions::default(), &LeaseSet::new())
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("symlink")
            || error.contains("contain")
            || error.contains("reparse"),
        "{error}"
    );
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn plugin_contributor_missing_source_reports_locator_and_hint() {
    if !containment_supported() {
        eprintln!("skipping: containment is unsupported");
        return;
    }
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }

    let (src, url, _commit) = build_repo(&[
        (
            "plugin.omni.yaml",
            "name: \"@acme/missing\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {}\n",
        ),
        ("dist/plugin.wasm", "module"),
    ]);
    drop(src);
    let (_ws, sources_root) = workspace();
    let manager = manager(&sources_root).await;
    let contributor = PluginRemoteContributor::new(
        vec![plugin_git_entry(&url)],
        ".",
        PluginSourceLimits::default(),
    );
    let error = contributor
        .contribute(&manager, &InstallOptions::default(), &LeaseSet::new())
        .await
        .unwrap_err();
    let diagnostic = omni_diagnostic::find(&error).expect("diagnostic");
    assert_eq!(diagnostic.code(), "plugin_source.materialize");
    let message = error.to_string();
    assert!(
        message.contains("cannot materialize plugin source"),
        "{message}"
    );
    assert!(
        message.contains(url.as_str().trim_end_matches('/')),
        "missing source locator in {message}"
    );
    assert!(
        diagnostic
            .hints()
            .iter()
            .any(|hint| hint.contains("omni remote-sources install --plugins")),
        "{:?}",
        diagnostic.hints()
    );
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn two_concurrent_plugin_resolves_share_one_checkout() {
    if !containment_supported() {
        eprintln!("skipping: containment is unsupported");
        return;
    }
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }

    let (_src, url, commit) = build_repo(&[
        (
            "plugin.omni.yaml",
            "name: \"@acme/concurrent\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {}\n",
        ),
        ("dist/plugin.wasm", "module"),
    ]);
    let (_ws, sources_root) = workspace();
    let manager = manager(&sources_root).await;
    let make = || {
        PluginSourceResolver::new(
            vec![plugin_git_entry(&url)],
            ".",
            PluginSourceLimits::default(),
        )
    };
    let first = make();
    let second = make();
    let options = InstallOptions::default();
    let first_leases = LeaseSet::new();
    let second_leases = LeaseSet::new();
    let (a, b) = tokio::join!(
        first.resolve(&manager, &options, &first_leases),
        second.resolve(&manager, &options, &second_leases)
    );
    let a = a.unwrap();
    let b = b.unwrap();
    assert_eq!(a.refs.len(), 1);
    assert_eq!(b.refs.len(), 1);
    assert_eq!(a.refs[0].pin, commit);
    assert_eq!(b.refs[0].pin, commit);
    assert_eq!(
        manager.store_entries().await.unwrap().len(),
        1,
        "one repository must produce one checkout"
    );

    manager
        .update_refs("plugin", RefUpdate::ReplaceComplete, &a.refs)
        .await
        .unwrap();
    manager
        .update_refs("plugin", RefUpdate::ReplaceComplete, &b.refs)
        .await
        .unwrap();
    let refs: serde_json::Value = serde_json::from_slice(
        &std::fs::read(sources_root.join("refs/plugin.json")).unwrap(),
    )
    .unwrap();
    let sources = refs["sources"]["git"].as_object().unwrap();
    assert_eq!(sources.len(), 1);
}

#[cfg(any(target_os = "linux", windows))]
#[tokio::test]
async fn resolved_git_subdir_is_normalized_for_identity() {
    if !containment_supported() {
        eprintln!("skipping: containment is unsupported");
        return;
    }
    if !git_available() {
        eprintln!("skipping: `git` is not available on PATH");
        return;
    }

    let (_src, url, commit) = build_repo(&[
        (
            "plugins/frontend/plugin.omni.yaml",
            "name: \"@acme/frontend\"\nversion: \"1.0.0\"\nprotocol: \">=0.1.0\"\nruntime: wasm\nentry: dist/plugin.wasm\nmodules: {}\n",
        ),
        ("plugins/frontend/dist/plugin.wasm", "module"),
    ]);
    let (_ws, sources_root) = workspace();
    let manager = manager(&sources_root).await;
    let resolver = PluginSourceResolver::new(
        plugin_entries(serde_json::json!([{
            "source": "git",
            "uri": url,
            "rev": "main",
            "subdir": "plugins//frontend/"
        }])),
        ".",
        PluginSourceLimits::default(),
    );
    let sources = resolver
        .resolve(&manager, &InstallOptions::default(), &LeaseSet::new())
        .await
        .unwrap();
    let omni_remote_source_contributors::PluginDescriptor::External(descriptor) =
        &sources.descriptors[0]
    else {
        panic!("expected external descriptor");
    };
    assert_eq!(
        descriptor.source.identity(),
        omni_plugin_configurations::ArtifactSourceIdentity::Git {
            pin: commit,
            subdir: Some("plugins/frontend".into()),
        }
    );
}
