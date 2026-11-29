//! A second, test-only source kind driven through the store core, proving a
//! kind plugs in without changes to the core, lockfile, refs or prune.
//!
//! The `fake` kind's locator is a local directory of snapshot subdirectories
//! and its selector a snapshot name. It resolves to a hash of the snapshot's
//! files and exports by copying them.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use omni_migration::MigrationStore;
use omni_remote_source::{
    RemoteSourceRef,
    driver::{
        Connection, DriverContext, DriverRegistry, SourceDriver, SourceSpec,
    },
    error::Error,
    manager::{
        RemoteSourceManager, StorePruneFilter, config::RemoteSourceConfig,
    },
    migration::{STORE_VERSION_FILE, StoreVersionStore, store_lock_path},
    registration::{RegistrationData, strip_verbatim_prefix},
};
use omni_utils::lock::LockGuard;
use system_traits::impls::RealSys;
use tempfile::TempDir;

#[derive(Default)]
struct FakeDriver {
    exports: AtomicUsize,
    resolves: AtomicUsize,
    /// Return this pin instead of the content hash.
    pin_override: Mutex<Option<String>>,
    /// Use this slug instead of the default.
    slug_override: Mutex<Option<String>>,
    /// Make the slug depend on the selector as well as the locator.
    selector_slug: Mutex<bool>,
    /// Fail after writing one file.
    fail_export: Mutex<bool>,
    /// Never finish exporting (for cancellation).
    hang_export: Mutex<bool>,
}

fn snapshot_hash(dir: &Path) -> std::io::Result<String> {
    let mut files: Vec<_> = std::fs::read_dir(dir)?
        .map(|e| e.map(|e| e.path()))
        .collect::<Result<_, _>>()?;
    files.sort();
    let mut hasher = blake3::Hasher::new();
    for file in files {
        hasher.update(file.file_name().unwrap().as_encoded_bytes());
        hasher.update(&std::fs::read(&file)?);
    }
    Ok(hasher.finalize().to_hex()[..16].to_string())
}

#[async_trait::async_trait]
impl SourceDriver<RealSys> for FakeDriver {
    fn kind(&self) -> &'static str {
        "fake"
    }

    fn slug(&self, spec: &SourceSpec) -> String {
        if let Some(slug) = self.slug_override.lock().unwrap().clone() {
            return slug;
        }
        let base = Path::new(&spec.locator)
            .file_name()
            .map(|name| {
                name.to_string_lossy()
                    .trim_start_matches('.')
                    .to_lowercase()
            })
            .unwrap_or_else(|| spec.locator.to_lowercase());
        if *self.selector_slug.lock().unwrap() {
            format!("{base}-{}", spec.selector.to_lowercase())
        } else {
            base
        }
    }

    async fn resolve(
        &self,
        ctx: &DriverContext<'_, RealSys>,
        spec: &SourceSpec,
        _locked: Option<&str>,
    ) -> Result<String, Error> {
        self.resolves.fetch_add(1, Ordering::SeqCst);
        if let Some(pin) = self.pin_override.lock().unwrap().clone() {
            return Ok(pin);
        }
        let snapshot = Path::new(spec.connection.expose()).join(&spec.selector);
        let pin = snapshot_hash(&snapshot).map_err(|e| {
            Error::custom(format!(
                "fake: cannot resolve {} `{}`: {e}",
                spec.locator, spec.selector
            ))
        })?;
        // Keep a copy in the raw cache, as a real driver would.
        let raw = ctx.raw_dir.join(&pin);
        std::fs::create_dir_all(&raw)?;
        for entry in std::fs::read_dir(&snapshot)? {
            let entry = entry?;
            std::fs::copy(entry.path(), raw.join(entry.file_name()))?;
        }
        Ok(pin)
    }

    async fn export(
        &self,
        ctx: &DriverContext<'_, RealSys>,
        _spec: &SourceSpec,
        pin: &str,
        dest: &Path,
    ) -> Result<(), Error> {
        self.exports.fetch_add(1, Ordering::SeqCst);
        if *self.hang_export.lock().unwrap() {
            std::future::pending::<()>().await;
        }
        let raw = ctx.raw_dir.join(pin);
        for entry in std::fs::read_dir(&raw)? {
            let entry = entry?;
            std::fs::copy(entry.path(), dest.join(entry.file_name()))?;
            if *self.fail_export.lock().unwrap() {
                return Err(Error::custom("fake: export failed halfway"));
            }
        }
        Ok(())
    }
}

/// A directory of snapshots `s1`, `s2`, each with one file.
fn snapshots() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, body) in [("s1", "one"), ("s2", "two")] {
        std::fs::create_dir_all(dir.path().join(name)).unwrap();
        std::fs::write(dir.path().join(name).join("file.txt"), body).unwrap();
    }
    dir
}

fn spec(snapshots: &Path, selector: &str) -> SourceSpec {
    let locator = snapshots.to_string_lossy().into_owned();
    SourceSpec {
        connection: Connection::new(locator.clone()),
        locator,
        selector: selector.to_string(),
    }
}

struct Workspace {
    _dir: TempDir,
    sources_root: PathBuf,
    store_root: PathBuf,
}

impl Workspace {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let sources_root = dir.path().join(".omni/sources");
        std::fs::create_dir_all(&sources_root).unwrap();
        let store_root = sources_root.join("store");
        Workspace {
            _dir: dir,
            sources_root,
            store_root,
        }
    }

    fn with_store(store_root: &Path) -> Self {
        Workspace {
            store_root: store_root.to_path_buf(),
            ..Workspace::new()
        }
    }

    fn lockfile(&self) -> PathBuf {
        self.sources_root.join("lock.json")
    }

    fn config(&self) -> RemoteSourceConfig {
        RemoteSourceConfig::builder()
            .lockfile_path(self.lockfile())
            .store_root_path(self.store_root.clone())
            .build()
    }

    async fn manager(
        &self,
        driver: &Arc<FakeDriver>,
    ) -> Result<RemoteSourceManager<RealSys>, Error> {
        let mut drivers = DriverRegistry::builtin();
        drivers.register(driver.clone());
        RemoteSourceManager::with_drivers(self.config(), RealSys, drivers).await
    }

    async fn git_only_manager(
        &self,
    ) -> Result<RemoteSourceManager<RealSys>, Error> {
        RemoteSourceManager::new(self.config(), RealSys).await
    }
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p.clone());
            }
            out.push(p);
        }
    }
    out.sort();
    out
}

#[tokio::test]
async fn a_fake_kind_materializes_locks_records_refs_and_prunes() {
    let snaps = snapshots();
    let ws = Workspace::new();
    let driver = Arc::new(FakeDriver::default());
    let manager = ws.manager(&driver).await.unwrap();
    let spec = spec(snaps.path(), "s1");

    let mat = manager.materialize_with("fake", &spec).await.unwrap();
    let slug = snaps
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .trim_start_matches('.')
        .to_lowercase();
    assert_eq!(
        mat.root,
        ws.store_root
            .join("trees")
            .join("fake")
            .join(&slug)
            .join(&mat.pin)
    );
    assert_eq!(
        std::fs::read_to_string(mat.root.join("file.txt")).unwrap(),
        "one"
    );

    // Locked: a second materialization takes the fast path.
    let again = manager.materialize_with("fake", &spec).await.unwrap();
    assert_eq!(again, mat);
    assert_eq!(driver.resolves.load(Ordering::SeqCst), 1);

    manager.persist_pins().await.unwrap();
    let lock: serde_json::Value =
        serde_json::from_slice(&std::fs::read(ws.lockfile()).unwrap()).unwrap();
    assert_eq!(
        lock["sources"]["fake"][&spec.locator]["s1"]["pin"],
        serde_json::Value::String(mat.pin.clone())
    );

    // Refs record the kind; reconcile keeps the pin they reference.
    manager
        .record_refs("test", &[])
        .await
        .expect("record empty refs");
    let refs =
        std::fs::read_to_string(ws.sources_root.join("refs").join("test.json"))
            .unwrap();
    assert!(refs.contains("\"sources\""), "{refs}");

    // Prune lists the entry with its kind and removes the raw cache with the
    // last tree.
    let all = StorePruneFilter {
        all: true,
        ..Default::default()
    };
    let listed = manager.prune_store(&all, true).await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].kind, "fake");
    assert_eq!(listed[0].remote, slug);
    assert_eq!(listed[0].pin, mat.pin);

    let only = vec![("fake".to_string(), slug.clone(), mat.pin.clone())];
    let removed = manager
        .prune_store(
            &StorePruneFilter {
                all: true,
                only: Some(&only),
                ..Default::default()
            },
            false,
        )
        .await
        .unwrap();
    assert_eq!(removed.len(), 1);
    assert!(!mat.root.exists());
    assert!(!ws.store_root.join("raw").join("fake").join(&slug).exists());
}

#[tokio::test]
async fn reconcile_keeps_fake_pins_referenced_by_refs() {
    let snaps = snapshots();
    let ws = Workspace::new();
    let driver = Arc::new(FakeDriver::default());
    let manager = ws.manager(&driver).await.unwrap();
    let s1 = spec(snaps.path(), "s1");
    let s2 = spec(snaps.path(), "s2");
    manager.materialize_with("fake", &s1).await.unwrap();
    manager.materialize_with("fake", &s2).await.unwrap();

    // A refs file written by hand, since `RemoteSource` has no fake variant.
    std::fs::create_dir_all(ws.sources_root.join("refs")).unwrap();
    std::fs::write(
        ws.sources_root.join("refs").join("test.json"),
        serde_json::json!({
            "version": "1.0.0",
            "sources": {"fake": {s1.locator.clone(): {"s1": {"pin": "x"}}}}
        })
        .to_string(),
    )
    .unwrap();
    manager.reconcile_pins().await.unwrap();

    let lock: serde_json::Value =
        serde_json::from_slice(&std::fs::read(ws.lockfile()).unwrap()).unwrap();
    let fake = &lock["sources"]["fake"][&s1.locator];
    assert!(fake.get("s1").is_some());
    assert!(fake.get("s2").is_none(), "{lock}");
}

#[tokio::test]
async fn prune_protects_a_reference_whose_slug_depends_on_the_selector() {
    let snaps = snapshots();
    let shared = tempfile::tempdir().unwrap();
    let store = shared.path().join("store");
    let driver = Arc::new(FakeDriver::default());
    *driver.selector_slug.lock().unwrap() = true;

    // The slug must be a pure function of locator and selector; the connection
    // (and its credentials) must not change it.
    let base = spec(snaps.path(), "s1");
    let mut other_connection = base.clone();
    other_connection.connection =
        Connection::new("https://user:token@example.com/other");
    assert_eq!(driver.slug(&base), driver.slug(&other_connection));
    assert_ne!(driver.slug(&base), driver.slug(&spec(snaps.path(), "s2")));

    let b = Workspace::with_store(&store);
    let manager = b.manager(&driver).await.unwrap();
    let mat = manager.materialize_with("fake", &base).await.unwrap();
    manager.record_refs("generator", &[]).await.unwrap();
    std::fs::create_dir_all(b.sources_root.join("refs")).unwrap();
    std::fs::write(
        b.sources_root.join("refs").join("generator.json"),
        serde_json::json!({
            "version": "1.0.0",
            "sources": {"fake": {base.locator.clone(): {"s1": {"pin": mat.pin.clone()}}}}
        })
        .to_string(),
    )
    .unwrap();
    let registrations: Vec<_> = std::fs::read_dir(store.join("workspaces"))
        .expect("workspaces dir")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension().and_then(|e| e.to_str()) == Some("json")
        })
        .collect();
    assert_eq!(registrations.len(), 1, "the registration was not written");
    let registration = RegistrationData::from_file_bytes(
        &registrations[0],
        &std::fs::read(&registrations[0]).unwrap(),
    )
    .expect("parse the registration");
    let expected_parent =
        std::fs::canonicalize(&b.sources_root).expect("canonical sources root");
    let expected = strip_verbatim_prefix(
        &expected_parent.join("lock.json").to_string_lossy(),
    );
    assert_eq!(registration.lockfile_path(), expected);

    let a = Workspace::with_store(&store);
    let peer = a.manager(&driver).await.unwrap();
    let filter = StorePruneFilter {
        larger_than: Some(1),
        ..Default::default()
    };
    let report = peer.prune_store_report(&filter, false).await.unwrap();
    assert_eq!(report.skipped_referenced.len(), 1, "{report:?}");
    assert!(report.removed.is_empty());
    assert!(mat.root.exists());

    let filter = StorePruneFilter {
        include_referenced: true,
        ..filter
    };
    let report = peer.prune_store_report(&filter, false).await.unwrap();
    assert_eq!(report.removed.len(), 1);
    assert!(!mat.root.exists());
}

#[tokio::test]
async fn concurrent_workspaces_export_once() {
    let snaps = snapshots();
    let shared = tempfile::tempdir().unwrap();
    let store = shared.path().join("store");
    let p = Workspace::with_store(&store);
    let u = Workspace::with_store(&store);
    let driver = Arc::new(FakeDriver::default());
    let mp = p.manager(&driver).await.unwrap();
    let mu = u.manager(&driver).await.unwrap();
    let spec = spec(snaps.path(), "s1");

    let (a, b) = tokio::join!(
        mp.materialize_with("fake", &spec),
        mu.materialize_with("fake", &spec)
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(a, b);
    assert_eq!(driver.exports.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn equal_slugs_of_different_kinds_never_share_a_lock_or_tree() {
    let snaps = snapshots();
    let ws = Workspace::new();
    let driver = Arc::new(FakeDriver::default());
    // The same string a git remote could use as its slug.
    *driver.slug_override.lock().unwrap() = Some("shared".to_string());
    let manager = ws.manager(&driver).await.unwrap();

    let mat = manager
        .materialize_with("fake", &spec(snaps.path(), "s1"))
        .await
        .unwrap();
    assert!(
        mat.root
            .starts_with(ws.store_root.join("trees/fake/shared"))
    );
    assert!(ws.store_root.join("locks/fake/shared.lock").exists());
    assert!(!ws.store_root.join("trees/git/shared").exists());
    assert!(!ws.store_root.join("locks/git/shared.lock").exists());
}

#[tokio::test]
async fn old_layout_entries_are_neither_listed_nor_pruned() {
    let ws = Workspace::new();
    let old_tree = ws.store_root.join("trees/https_3a_2f_2fhost_2fr/c1");
    let old_mirror = ws.store_root.join("git/https_3a_2f_2fhost_2fr.git");
    std::fs::create_dir_all(&old_tree).unwrap();
    std::fs::create_dir_all(&old_mirror).unwrap();
    std::fs::write(old_tree.join("a"), "a").unwrap();

    let manager = ws.git_only_manager().await.unwrap();
    let all = StorePruneFilter {
        all: true,
        ..Default::default()
    };
    assert!(manager.prune_store(&all, true).await.unwrap().is_empty());
    assert!(manager.prune_store(&all, false).await.unwrap().is_empty());
    assert!(old_tree.join("a").exists());
    assert!(old_mirror.exists());
}

#[tokio::test]
async fn unsafe_pins_are_rejected_before_anything_is_written() {
    let snaps = snapshots();
    for bad in ["../x", "a/b", "A1", "", "x.manifest", ".hidden"] {
        let ws = Workspace::new();
        let driver = Arc::new(FakeDriver::default());
        *driver.pin_override.lock().unwrap() = Some(bad.to_string());
        let manager = ws.manager(&driver).await.unwrap();

        let error = manager
            .materialize_with("fake", &spec(snaps.path(), "s1"))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("fake") && error.contains("unsafe pin"),
            "{error}"
        );
        assert!(!ws.store_root.join("trees").exists(), "{bad}");
        assert_eq!(driver.exports.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn a_failed_export_leaves_no_tree_pending_dir_or_pin() {
    let snaps = snapshots();
    let ws = Workspace::new();
    let driver = Arc::new(FakeDriver::default());
    *driver.fail_export.lock().unwrap() = true;
    let manager = ws.manager(&driver).await.unwrap();
    let spec = spec(snaps.path(), "s1");

    assert!(manager.materialize_with("fake", &spec).await.is_err());
    assert!(!ws.store_root.join("trees").exists());
    let pending: Vec<_> = std::fs::read_dir(ws.store_root.join(".pending"))
        .map(|d| d.flatten().collect())
        .unwrap_or_default();
    assert!(pending.is_empty(), "{pending:?}");
    manager.persist_pins().await.unwrap();
    let lock = std::fs::read_to_string(ws.lockfile()).unwrap_or_default();
    assert!(!lock.contains("fake"), "{lock}");
}

#[tokio::test]
async fn a_deleted_tree_is_re_exported_from_the_raw_cache() {
    let snaps = snapshots();
    let ws = Workspace::new();
    let driver = Arc::new(FakeDriver::default());
    let manager = ws.manager(&driver).await.unwrap();
    let spec = spec(snaps.path(), "s1");
    let mat = manager.materialize_with("fake", &spec).await.unwrap();

    std::fs::remove_dir_all(ws.store_root.join("trees")).unwrap();
    let again = manager.materialize_with("fake", &spec).await.unwrap();
    assert_eq!(again, mat);
    assert_eq!(driver.exports.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_failed_resolve_names_the_kind_and_locator() {
    let ws = Workspace::new();
    let driver = Arc::new(FakeDriver::default());
    let manager = ws.manager(&driver).await.unwrap();
    let missing = ws.sources_root.join("no-such-snapshots");

    let error = manager
        .materialize_with("fake", &spec(&missing, "s1"))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("fake"), "{error}");
    assert!(error.contains("no-such-snapshots"), "{error}");
}

#[tokio::test]
async fn a_locked_pin_must_not_change_during_resolve() {
    let snaps = snapshots();
    let ws = Workspace::new();
    let driver = Arc::new(FakeDriver::default());
    let manager = ws.manager(&driver).await.unwrap();
    let spec = spec(snaps.path(), "s1");
    let mat = manager.materialize_with("fake", &spec).await.unwrap();
    manager.persist_pins().await.unwrap();
    let before = std::fs::read(ws.lockfile()).unwrap();

    // Lose the tree so the slow path runs, then have the driver drift.
    std::fs::remove_dir_all(ws.store_root.join("trees")).unwrap();
    *driver.pin_override.lock().unwrap() = Some("other".to_string());
    let reopened = ws.manager(&driver).await.unwrap();
    let error = reopened
        .materialize_with("fake", &spec)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains(&mat.pin) && error.contains("other"),
        "{error}"
    );
    assert!(!ws.store_root.join("trees").exists());
    reopened.persist_pins().await.unwrap();
    assert_eq!(std::fs::read(ws.lockfile()).unwrap(), before);
}

#[tokio::test]
async fn h_prefixed_and_unsafe_slugs_are_hashed() {
    let snaps = snapshots();
    for slug in ["h-abc", "Upper"] {
        let ws = Workspace::new();
        let driver = Arc::new(FakeDriver::default());
        *driver.slug_override.lock().unwrap() = Some(slug.to_string());
        let manager = ws.manager(&driver).await.unwrap();
        let mat = manager
            .materialize_with("fake", &spec(snaps.path(), "s1"))
            .await
            .unwrap();
        let on_disk = mat
            .root
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(on_disk.starts_with("h-") && on_disk != slug, "{on_disk}");
    }
}

#[tokio::test]
async fn load_errors_leave_the_file_unchanged() {
    let cases = [
        // (a) the old git-only shape
        r#"{"version":"1.0.0","git":{"https://h/r.git":{"main":{"commit":"c1"}}}}"#,
        // (b) an unknown entry field
        r#"{"version":"1.0.0","sources":{"git":{"https://h/r.git":{"main":{"pin":"c1","x":1}}}}}"#,
        // (c) a kind with no driver
        r#"{"version":"1.0.0","sources":{"registry":{}}}"#,
        // (d) no sources
        r#"{"version":"1.0.0"}"#,
        // an unsafe pin
        r#"{"version":"1.0.0","sources":{"git":{"https://h/r.git":{"main":{"pin":"../x"}}}}}"#,
    ];
    for doc in cases {
        let ws = Workspace::new();
        std::fs::write(ws.lockfile(), doc).unwrap();
        let error = match ws.git_only_manager().await {
            Ok(_) => panic!("loaded {doc}"),
            Err(error) => error.to_string(),
        };
        if doc.contains("registry") {
            assert!(error.contains("registry"), "{error}");
        }
        if doc.contains("../x") {
            assert!(error.contains("../x"), "{error}");
        }
        assert_eq!(std::fs::read_to_string(ws.lockfile()).unwrap(), doc);
    }
}

#[tokio::test]
async fn refs_naming_an_unknown_kind_fail_reconcile_without_writing() {
    let ws = Workspace::new();
    let manager = ws.git_only_manager().await.unwrap();
    std::fs::create_dir_all(ws.sources_root.join("refs")).unwrap();
    let refs = ws.sources_root.join("refs").join("x.json");
    let doc = r#"{"version":"1.0.0","sources":{"registry":{}}}"#;
    std::fs::write(&refs, doc).unwrap();

    let error = manager.reconcile_pins().await.unwrap_err().to_string();
    assert!(error.contains("registry"), "{error}");
    assert_eq!(std::fs::read_to_string(&refs).unwrap(), doc);
    assert!(!ws.lockfile().exists());
}

#[tokio::test]
async fn a_newer_store_layout_is_refused() {
    let snaps = snapshots();
    let ws = Workspace::new();
    std::fs::create_dir_all(&ws.store_root).unwrap();
    std::fs::write(ws.store_root.join("VERSION"), "2\n").unwrap();
    let driver = Arc::new(FakeDriver::default());
    let manager = ws.manager(&driver).await.unwrap();

    assert!(
        manager
            .materialize_with("fake", &spec(snaps.path(), "s1"))
            .await
            .is_err()
    );
    let written: Vec<_> = files_under(&ws.store_root)
        .into_iter()
        .filter(|p| !p.starts_with(ws.store_root.join("locks")))
        .collect();
    assert_eq!(written, vec![ws.store_root.join("VERSION")]);
}

#[tokio::test]
async fn record_refs_writes_the_kind_neutral_shape() {
    let ws = Workspace::new();
    let manager = ws.git_only_manager().await.unwrap();
    let source = omni_remote_source::RemoteSource::Git {
        uri: url::Url::parse("https://user:token@HOST/r.git/").unwrap(),
        rev: "main".to_string(),
    };
    manager
        .record_refs(
            "t",
            &[RemoteSourceRef {
                source,
                pin: "c1".to_string(),
            }],
        )
        .await
        .unwrap();
    let refs: serde_json::Value = serde_json::from_slice(
        &std::fs::read(ws.sources_root.join("refs/t.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        refs["sources"]["git"]["https://host/r.git"]["main"]["pin"],
        "c1"
    );
    assert!(!refs.to_string().contains("token"));
}

#[tokio::test]
async fn persisting_never_overwrites_a_pin_another_process_changed() {
    let snaps = snapshots();
    let ws = Workspace::new();
    let driver = Arc::new(FakeDriver::default());
    let s1 = spec(snaps.path(), "s1");
    let s2 = spec(snaps.path(), "s2");
    let lock = |pin: &str| {
        serde_json::json!({
            "version": "1.0.0",
            "sources": {"fake": {s1.locator.clone(): {"s1": {"pin": pin}}}}
        })
        .to_string()
    };
    std::fs::write(ws.lockfile(), lock("old")).unwrap();

    // This manager loads `old` and only resolves s2.
    let manager = ws.manager(&driver).await.unwrap();
    manager.materialize_with("fake", &s2).await.unwrap();

    // Another process re-locks s1 meanwhile (e.g. `install --update`).
    std::fs::write(ws.lockfile(), lock("new")).unwrap();
    manager.persist_pins().await.unwrap();

    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(ws.lockfile()).unwrap()).unwrap();
    let pins = &saved["sources"]["fake"][&s1.locator];
    assert_eq!(pins["s1"]["pin"], "new", "{saved}");
    assert!(pins.get("s2").is_some(), "{saved}");

    // A later save does not replay our already-saved s2 pin over a newer one.
    let mut edited = saved.clone();
    edited["sources"]["fake"][&s1.locator]["s2"]["pin"] = "later".into();
    std::fs::write(ws.lockfile(), edited.to_string()).unwrap();
    manager.persist_pins().await.unwrap();
    let again: serde_json::Value =
        serde_json::from_slice(&std::fs::read(ws.lockfile()).unwrap()).unwrap();
    assert_eq!(again["sources"]["fake"][&s1.locator]["s2"]["pin"], "later");
}

fn pending_entries(store: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(store.join(".pending"))
        .map(|d| d.flatten().map(|e| e.path()).collect())
        .unwrap_or_default()
}

/// An abandoned pending directory: its lock file is old and nobody holds it.
fn abandoned_pending(store: &Path, name: &str) -> (PathBuf, PathBuf) {
    let path = store.join(".pending").join(name);
    std::fs::create_dir_all(path.join("sub")).unwrap();
    std::fs::write(path.join("sub/f"), "x").unwrap();
    let lock = store.join(".pending").join(format!("{name}.lock"));
    let file = std::fs::File::create(&lock).unwrap();
    file.set_modified(
        std::time::SystemTime::now() - std::time::Duration::from_secs(3600),
    )
    .unwrap();
    (path, lock)
}

#[tokio::test]
async fn a_cancelled_publish_leaves_nothing_pending() {
    let snaps = snapshots();
    let ws = Workspace::new();
    let driver = Arc::new(FakeDriver::default());
    *driver.hang_export.lock().unwrap() = true;
    let manager = ws.manager(&driver).await.unwrap();
    let spec = spec(snaps.path(), "s1");

    let cancelled = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        manager.materialize_with("fake", &spec),
    )
    .await;
    assert!(cancelled.is_err(), "the export should still be running");
    assert_eq!(driver.exports.load(Ordering::SeqCst), 1);
    let left = pending_entries(&ws.store_root);
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn prune_reclaims_abandoned_pending_paths_and_skips_live_ones() {
    let ws = Workspace::new();
    let driver = Arc::new(FakeDriver::default());
    let manager = ws.manager(&driver).await.unwrap();
    manager.store_entries().await.unwrap();
    std::fs::create_dir_all(&ws.store_root).unwrap();
    let (dead, dead_lock) = abandoned_pending(&ws.store_root, "1-1-0");
    let (live, live_lock) = abandoned_pending(&ws.store_root, "2-2-0");
    let held = omni_utils::lock::LockGuard::acquire_exclusive(&live_lock)
        .await
        .unwrap();
    let filter = StorePruneFilter {
        all: true,
        ..Default::default()
    };

    let dry = manager.prune_store_report(&filter, true).await.unwrap();
    assert_eq!(dry.reclaimed_pending, vec![dead.clone()]);
    assert!(dead.exists() && dead_lock.exists());

    let real = manager.prune_store_report(&filter, false).await.unwrap();
    assert_eq!(real.reclaimed_pending, vec![dead.clone()]);
    assert!(!dead.exists() && !dead_lock.exists());
    assert!(live.exists() && live_lock.exists());
    drop(held);
}

#[tokio::test]
async fn a_publish_reclaims_abandoned_pending_paths() {
    let snaps = snapshots();
    let ws = Workspace::new();
    let driver = Arc::new(FakeDriver::default());
    let manager = ws.manager(&driver).await.unwrap();
    let (dead, dead_lock) = abandoned_pending(&ws.store_root, "1-1-0");
    let spec = spec(snaps.path(), "s1");

    manager.materialize_with("fake", &spec).await.unwrap();
    assert!(!dead.exists() && !dead_lock.exists());
    let left = pending_entries(&ws.store_root);
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn the_locked_fast_path_refuses_a_newer_store_layout() {
    let snaps = snapshots();
    let ws = Workspace::new();
    let driver = Arc::new(FakeDriver::default());
    let manager = ws.manager(&driver).await.unwrap();
    let spec = spec(snaps.path(), "s1");
    manager.materialize_with("fake", &spec).await.unwrap();
    std::fs::write(ws.store_root.join("VERSION"), "2\n").unwrap();
    let before = files_under(&ws.store_root);

    for leased in [false, true] {
        let error = if leased {
            manager
                .materialize_leased_with("fake", &spec)
                .await
                .err()
                .expect("newer layout")
        } else {
            manager
                .materialize_with("fake", &spec)
                .await
                .err()
                .expect("newer layout")
        };
        assert!(format!("{error:#}").contains("layout 2"), "{error:#}");
    }
    assert_eq!(files_under(&ws.store_root), before, "nothing was written");
}

#[tokio::test]
async fn prune_refuses_a_newer_store_layout_before_reclaiming_pending_paths() {
    let snaps = snapshots();
    let ws = Workspace::new();
    let driver = Arc::new(FakeDriver::default());
    let manager = ws.manager(&driver).await.unwrap();
    manager
        .materialize_with("fake", &spec(snaps.path(), "s1"))
        .await
        .unwrap();
    let (dead, dead_lock) = abandoned_pending(&ws.store_root, "1-1-0");
    std::fs::write(ws.store_root.join("VERSION"), "2\n").unwrap();
    let filter = StorePruneFilter {
        all: true,
        ..Default::default()
    };

    for dry_run in [true, false] {
        let error = manager
            .prune_store_report(&filter, dry_run)
            .await
            .expect_err("newer layout");
        assert!(format!("{error:#}").contains("layout 2"), "{error:#}");
    }
    assert!(dead.exists() && dead_lock.exists(), "pending left in place");
}

/// The on-disk slug the fake driver gives one snapshot set.
fn fake_slug(snaps: &Path) -> String {
    snaps
        .file_name()
        .unwrap()
        .to_string_lossy()
        .trim_start_matches('.')
        .to_lowercase()
}

/// Block until a store writer holds the shared guard, so a `try` on the
/// exclusive migration guard reports contention. Bounded, so a writer that
/// never joins fails the test instead of hanging it.
async fn wait_until_the_store_guard_is_busy(store_root: &Path) {
    let path = store_lock_path(store_root);
    for _ in 0..400 {
        let file = omni_migration::open_lock(&RealSys, &path).unwrap();
        if omni_migration::MigrationGuard::try_acquire_exclusive(file)
            .unwrap()
            .is_none()
        {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    panic!("the store writer never joined {path:?}");
}

fn try_migration_guard(
    store_root: &Path,
) -> Option<
    omni_migration::MigrationGuard<
        <RealSys as system_traits::BaseFsOpen>::File,
    >,
> {
    let file =
        omni_migration::open_lock(&RealSys, &store_lock_path(store_root))
            .unwrap();
    omni_migration::MigrationGuard::try_acquire_exclusive(file).unwrap()
}

#[tokio::test]
async fn a_real_prune_of_a_missing_store_writes_nothing() {
    let ws = Workspace::new();
    let manager = ws.git_only_manager().await.unwrap();
    let filter = StorePruneFilter {
        all: true,
        ..Default::default()
    };

    let report = manager.prune_store_report(&filter, false).await.unwrap();

    assert!(report.removed.is_empty());
    assert!(report.skipped_in_use.is_empty());
    assert!(report.skipped_referenced.is_empty());
    assert!(report.failed.is_empty());
    assert!(report.reclaimed_pending.is_empty());
    assert!(!ws.store_root.exists(), "prune created the store root");
    assert!(!store_lock_path(&ws.store_root).exists());
}

#[tokio::test]
async fn a_first_store_write_creates_the_marker_and_observation_leaves_it_alone()
 {
    let snaps = snapshots();
    let ws = Workspace::new();
    let driver = Arc::new(FakeDriver::default());
    let manager = ws.manager(&driver).await.unwrap();

    // Read-only access to a missing store creates nothing.
    manager.store_entries().await.unwrap();
    assert!(!ws.store_root.exists());
    assert_eq!(
        StoreVersionStore::new(RealSys, &ws.store_root)
            .observe()
            .unwrap_err(),
        omni_migration::Error::MissingVersion
    );
    assert!(!ws.store_root.exists(), "observation created the marker");

    // The ordinary create path writes the marker.
    let spec = spec(snaps.path(), "s1");
    manager.materialize_with("fake", &spec).await.unwrap();
    let marker = ws.store_root.join(STORE_VERSION_FILE);
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "1\n");

    // A later normal write (the fast path) leaves the marker unchanged.
    manager.materialize_with("fake", &spec).await.unwrap();
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), "1\n");
    let stamp = StoreVersionStore::new(RealSys, &ws.store_root)
        .observe()
        .unwrap();
    assert_eq!(stamp.version, omni_migration::Version(1));
    assert_eq!(stamp.chain, omni_remote_source::migration::STORE_CHAIN);
}

#[tokio::test]
async fn a_migration_guard_excludes_store_writers_and_shared_writers_coexist() {
    let snaps = snapshots();
    let ws = Workspace::new();
    let driver = Arc::new(FakeDriver::default());
    std::fs::create_dir_all(&ws.store_root).unwrap();
    std::fs::write(ws.store_root.join(STORE_VERSION_FILE), "1\n").unwrap();
    let store_root = ws.store_root.clone();
    let spec = spec(snaps.path(), "s1");

    // An exclusive migration session blocks a real materialization.
    let store = StoreVersionStore::new(RealSys, store_root.clone());
    let session = store.begin_migration().unwrap();
    let manager = ws.manager(&driver).await.unwrap();
    let spec_for_task = spec.clone();
    let mut handle = tokio::spawn(async move {
        manager.materialize_with("fake", &spec_for_task).await
    });
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(100),
            &mut handle
        )
        .await
        .is_err(),
        "a writer completed while the migration guard was held"
    );
    drop(session);

    tokio::time::timeout(std::time::Duration::from_secs(5), &mut handle)
        .await
        .expect("the writer finished after the migration released")
        .unwrap()
        .unwrap();

    // Two ordinary writers both take the shared guard and do not block.
    let shared = LockGuard::acquire_shared(store_lock_path(&store_root))
        .await
        .unwrap();
    let manager = ws.manager(&driver).await.unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        manager.materialize_with("fake", &spec),
    )
    .await
    .expect("a shared writer does not wait for another shared writer")
    .unwrap();
    drop(shared);
    assert_eq!(
        std::fs::read_to_string(store_root.join(STORE_VERSION_FILE)).unwrap(),
        "1\n"
    );
}

#[tokio::test]
async fn the_store_guard_orders_with_the_remote_and_workspace_locks() {
    let snaps = snapshots();
    let ws = Workspace::new();
    let driver = Arc::new(FakeDriver::default());
    std::fs::create_dir_all(&ws.store_root).unwrap();
    std::fs::write(ws.store_root.join(STORE_VERSION_FILE), "1\n").unwrap();
    let store_root = ws.store_root.clone();

    // store guard, then the per-remote lock: a writer waits on the remote lock
    // while already holding the store guard, so a migration must wait too.
    let remote_lock = store_root
        .join("locks")
        .join("fake")
        .join(format!("{}.lock", fake_slug(snaps.path())));
    let held_remote = LockGuard::acquire_exclusive(&remote_lock).await.unwrap();
    let manager = ws.manager(&driver).await.unwrap();
    let spec = spec(snaps.path(), "s1");
    let handle =
        tokio::spawn(
            async move { manager.materialize_with("fake", &spec).await },
        );
    wait_until_the_store_guard_is_busy(&store_root).await;
    assert!(
        try_migration_guard(&store_root).is_none(),
        "a migration must not start while a writer waits on the remote lock"
    );
    drop(held_remote);
    tokio::time::timeout(std::time::Duration::from_secs(5), handle)
        .await
        .expect("no deadlock between the store and remote locks")
        .unwrap()
        .unwrap();
    assert!(try_migration_guard(&store_root).is_some());

    // store guard, then the workspace advisory lock: the reference batch holds
    // the store guard while it waits for the advisory lock, with no cycle.
    let advisory = ws.sources_root.join("lock.json.lock");
    let held_advisory = LockGuard::acquire_exclusive(&advisory).await.unwrap();
    let manager = ws.manager(&driver).await.unwrap();
    let reference = RemoteSourceRef {
        source: omni_remote_source::RemoteSource::Git {
            uri: "https://example.com/repo.git".parse().unwrap(),
            rev: "main".to_string(),
        },
        pin: "c1".to_string(),
    };
    let handle = tokio::spawn(async move {
        manager
            .update_refs(
                "guard",
                omni_remote_source::refs::RefUpdate::ReplaceComplete,
                &[reference],
            )
            .await
    });
    wait_until_the_store_guard_is_busy(&store_root).await;
    assert!(
        try_migration_guard(&store_root).is_none(),
        "a migration must not start while the reference batch holds the store guard"
    );
    drop(held_advisory);
    tokio::time::timeout(std::time::Duration::from_secs(5), handle)
        .await
        .expect("no deadlock between the store and advisory locks")
        .unwrap()
        .unwrap();
    assert!(try_migration_guard(&store_root).is_some());
    assert!(
        ws.store_root.join("workspaces").is_dir(),
        "the guarded registration was written"
    );
    assert_eq!(
        std::fs::read_to_string(ws.store_root.join(STORE_VERSION_FILE))
            .unwrap(),
        "1\n"
    );
}
