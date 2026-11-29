//! RFC 0032 observation and a zero-step migration catalog for the projection
//! ledger.
//!
//! The ledger keeps its current `1.0.0` document. This module only makes it
//! observable by the shared migration contract: it reads the document, maps the
//! version tag, computes a content revision, checks the additive chain
//! sidecar, and holds the ledger guard in a session. No transition is defined
//! and no document is rewritten.
//!
//! # Chain and sidecar
//!
//! The ledger belongs to the [`CHAIN`] chain. A normal save writes
//! `<ledger>.chain` beside the document ([`chain_bytes`]). Until that sidecar
//! exists, an existing ledger is read as this adapter's legacy chain for the
//! observed version; observation itself writes nothing. A ledger whose sidecar
//! names a different chain is a `ChainMismatch`.
//!
//! # Guard and lock order
//!
//! Mutations take `<ledger>.lock` exclusively for the whole read-modify-write:
//! the ordinary path calls [`crate::ledger::begin_guard`] before loading and
//! keeps the guard through `save_locked`; a migration session takes the same
//! file in [`begin_migration`](omni_migration::MigrationStore::begin_migration).
//!
//! Projection operates on workspace files. It must not hold this ledger guard
//! while waiting on a source-store lock (materialization, leases, pin
//! persistence) or the generator session lock. Materialize and resolve sources
//! first, then take the ledger guard for load -> mutate -> save. A future
//! migration step follows the same order: acquire the source-store and
//! generator locks it needs, release them, and only then take this guard.

use std::path::{Path, PathBuf};

use omni_migration::{
    AuthorizedStep, BackendSupport, Catalog, CatalogId, Chain, ChainBinding,
    ChainName, Error, GuardedObservation, MigrationGuard, MigrationSession,
    MigrationStore, Revision, Stamp, Step, StepCapabilities, StepId,
    StepOutcome, StoreId, Version, open_lock,
};
use serde_json::Value;
use system_traits::{FsFileLock, FsRead, FsReadAsync};

use crate::ledger::Ledger;

/// The chain this store belongs to. It is written beside the ledger in a
/// `.chain` sidecar once the ledger is next saved.
pub const CHAIN: ChainName = ChainName::new("projection-ledger");

/// The catalog identity for the zero-step projection-ledger chain.
pub const CATALOG: CatalogId = CatalogId(0x0032_0005);

/// The only ledger version this build reads.
pub const CURRENT: Version = Version(1);

/// Suffix of the sidecar that records [`CHAIN`].
pub const CHAIN_SUFFIX: &str = ".chain";

/// The sidecar path for `path`.
pub fn chain_path_for(path: &Path) -> PathBuf {
    sidecar_path(path, CHAIN_SUFFIX)
}

/// The bytes a normal save writes to the chain sidecar.
pub fn chain_bytes() -> &'static [u8] {
    b"projection-ledger\n"
}

/// A step type for the zero-step chain. No value exists today; a future
/// migration adds variants and a real catalog edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProjectionLedgerStep {}

impl StepId for ProjectionLedgerStep {
    fn stable_id(&self) -> u32 {
        match *self {}
    }
}

/// The read-only catalog for the projection-ledger chain.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProjectionLedgerCatalog;

impl ProjectionLedgerCatalog {
    pub fn new() -> Self {
        Self
    }

    fn binding(&self) -> ChainBinding {
        ledger_chain().binding(CHAIN)
    }

    fn backend(&self) -> BackendSupport {
        // `atomic_file::write` stages and replaces the document but does not
        // sync the parent directory. Every future step is therefore refused
        // until the backend grows a parent sync.
        BackendSupport {
            durable: false,
            atomic_publish: true,
        }
    }
}

fn ledger_chain() -> Chain<'static, ProjectionLedgerStep> {
    Chain::new(CURRENT, &[])
        .expect("the static projection-ledger chain is valid")
}

impl Catalog<ProjectionLedgerStep> for ProjectionLedgerCatalog {
    fn id(&self) -> CatalogId {
        CATALOG
    }

    fn binding(&self) -> ChainBinding {
        self.binding()
    }

    fn backend(&self) -> BackendSupport {
        self.backend()
    }

    fn capabilities(
        &self,
        _step: Step<ProjectionLedgerStep>,
    ) -> Option<StepCapabilities> {
        None
    }
}

/// The projection ledger as a migration store.
pub struct ProjectionLedgerStore<S> {
    sys: S,
    path: PathBuf,
}

impl<S> ProjectionLedgerStore<S> {
    pub fn new(sys: S, path: impl Into<PathBuf>) -> Self {
        Self {
            sys,
            path: path.into(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl<S: FsRead> ProjectionLedgerStore<S> {
    /// Observe without taking the guard or writing anything. The ledger is one
    /// atomically replaced document, so a single read is coherent.
    pub fn observe(&self) -> Result<Stamp, Error> {
        read_stamp(&self.sys, &self.path)
    }
}

impl<S> Catalog<ProjectionLedgerStep> for ProjectionLedgerStore<S> {
    fn id(&self) -> CatalogId {
        CATALOG
    }

    fn binding(&self) -> ChainBinding {
        ProjectionLedgerCatalog.binding()
    }

    fn backend(&self) -> BackendSupport {
        ProjectionLedgerCatalog.backend()
    }

    fn capabilities(
        &self,
        _step: Step<ProjectionLedgerStep>,
    ) -> Option<StepCapabilities> {
        None
    }
}

impl<S> MigrationStore<ProjectionLedgerStep> for ProjectionLedgerStore<S>
where
    S: omni_migration::MigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock,
{
    type Session<'a>
        = ProjectionLedgerSession<'a, S>
    where
        Self: 'a;

    fn begin_migration(&self) -> Result<Self::Session<'_>, Error> {
        let lock_path = crate::ledger::guard_path_for(&self.path);
        let file = open_lock(&self.sys, &lock_path)?;
        let guard = MigrationGuard::acquire_exclusive(file)?;
        Ok(ProjectionLedgerSession {
            store: self,
            _guard: guard,
        })
    }
}

/// A guarded projection-ledger session.
pub struct ProjectionLedgerSession<'a, S>
where
    S: omni_migration::MigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock,
{
    store: &'a ProjectionLedgerStore<S>,
    _guard: MigrationGuard<<S as system_traits::BaseFsOpen>::File>,
}

impl<S> Catalog<ProjectionLedgerStep> for ProjectionLedgerSession<'_, S>
where
    S: omni_migration::MigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock,
{
    fn id(&self) -> CatalogId {
        CATALOG
    }

    fn binding(&self) -> ChainBinding {
        ProjectionLedgerCatalog.binding()
    }

    fn backend(&self) -> BackendSupport {
        ProjectionLedgerCatalog.backend()
    }

    fn capabilities(
        &self,
        _step: Step<ProjectionLedgerStep>,
    ) -> Option<StepCapabilities> {
        None
    }
}

impl<S> MigrationSession<ProjectionLedgerStep>
    for ProjectionLedgerSession<'_, S>
where
    S: omni_migration::MigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock,
{
    fn observe(&self) -> Result<GuardedObservation, Error> {
        Ok(GuardedObservation::Ready(self.store.observe()?))
    }

    fn probe(&self) -> BackendSupport {
        ProjectionLedgerCatalog.backend()
    }

    fn apply(
        &mut self,
        _step: AuthorizedStep<ProjectionLedgerStep>,
    ) -> StepOutcome {
        // The production catalog has no edge. A runner cannot reach this
        // without a test-only catalog.
        StepOutcome::NotCommitted(Error::MissingStep)
    }
}

/// Read and validate the ledger into a migration stamp.
///
/// A missing ledger is `MissingVersion`: the workspace has no recorded links
/// yet, and observation must not create the file, its directory or a lock.
pub fn read_stamp(sys: &impl FsRead, path: &Path) -> Result<Stamp, Error> {
    check_chain(sys, path)?;
    let bytes = match sys.fs_read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::MissingVersion);
        }
        Err(error) => return Err(Error::from(error)),
    };
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|error| Error::MalformedDocument(error.to_string()))?;
    let version = ledger_version(&value)?;
    let _: Ledger = serde_json::from_slice(&bytes)
        .map_err(|error| Error::MalformedDocument(error.to_string()))?;
    Ok(Stamp {
        store: store_id(path),
        chain: CHAIN,
        revision: Revision(revision(&bytes)),
        version,
    })
}

fn check_chain(sys: &impl FsRead, path: &Path) -> Result<(), Error> {
    let chain_path = chain_path_for(path);
    match sys.fs_read(&chain_path) {
        Ok(bytes) => validate_chain_bytes(&bytes),
        // Existing ledgers were written before the chain sidecar existed. They
        // are the legacy projection-ledger chain until the next normal save
        // records the sidecar.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::from(error)),
    }
}

/// Ordinary async loaders use the same read-only chain check as observation.
pub(crate) async fn check_chain_async(
    sys: &(impl FsReadAsync + Sync),
    path: &Path,
) -> Result<(), Error> {
    let chain_path = chain_path_for(path);
    match sys.fs_read_async(&chain_path).await {
        Ok(bytes) => validate_chain_bytes(&bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::from(error)),
    }
}

fn validate_chain_bytes(bytes: &[u8]) -> Result<(), Error> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::MalformedChain)?;
    if text.trim() == CHAIN.as_str() {
        Ok(())
    } else {
        Err(Error::ChainMismatch)
    }
}

fn ledger_version(value: &Value) -> Result<Version, Error> {
    let version = value
        .get("version")
        .ok_or(Error::MissingVersion)?
        .as_str()
        .ok_or(Error::MalformedVersion)?;
    if version == "1.0.0" {
        return Ok(CURRENT);
    }
    if is_version_tag(version) {
        Err(Error::UnknownTag)
    } else {
        Err(Error::MalformedVersion)
    }
}

fn is_version_tag(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())
        })
}

fn revision(bytes: &[u8]) -> u64 {
    let hash = blake3::hash(bytes);
    u64::from_le_bytes(hash.as_bytes()[..8].try_into().expect("8 bytes"))
}

fn store_id(path: &Path) -> StoreId {
    let hash = blake3::hash(path.as_os_str().as_encoded_bytes());
    StoreId(u64::from_le_bytes(
        hash.as_bytes()[..8].try_into().expect("8 bytes"),
    ))
}

pub(crate) fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(suffix);
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use omni_migration::StoreState;
    use system_traits::impls::RealSys;

    fn write_ledger(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("links.json");
        std::fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn a_current_ledger_observes_as_version_one_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_ledger(
            dir.path(),
            r#"{"version":"1.0.0","links":[{"source_id":"s","dest":"d","target":"t","kind":"symlink","source_pin":"p"}]}"#,
        );
        let before = std::fs::read(&path).unwrap();
        let store = ProjectionLedgerStore::new(RealSys, path.clone());

        let stamp = store.observe().unwrap();

        assert_eq!(stamp.version, CURRENT);
        assert_eq!(stamp.chain, CHAIN);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!chain_path_for(&path).exists());
        assert!(!crate::ledger::guard_path_for(&path).exists());
    }

    #[test]
    fn a_missing_ledger_is_missing_version_and_creates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/links.json");
        let store = ProjectionLedgerStore::new(RealSys, path.clone());

        assert_eq!(store.observe().unwrap_err(), Error::MissingVersion);
        assert!(!dir.path().join("nested").exists(), "no directory created");
        assert!(!crate::ledger::guard_path_for(&path).exists());
    }

    #[test]
    fn a_chain_sidecar_is_verified() {
        let dir = tempfile::tempdir().unwrap();
        let path =
            write_ledger(dir.path(), r#"{"version":"1.0.0","links":[]}"#);
        std::fs::write(chain_path_for(&path), chain_bytes()).unwrap();
        assert_eq!(
            ProjectionLedgerStore::new(RealSys, path.clone())
                .observe()
                .unwrap()
                .version,
            CURRENT
        );

        std::fs::write(chain_path_for(&path), b"source-pins\n").unwrap();
        assert_eq!(
            ProjectionLedgerStore::new(RealSys, path)
                .observe()
                .unwrap_err(),
            Error::ChainMismatch
        );
    }

    #[test]
    fn a_newer_version_is_unknown_not_malformed() {
        let dir = tempfile::tempdir().unwrap();
        let path =
            write_ledger(dir.path(), r#"{"version":"2.0.0","links":[]}"#);
        assert_eq!(
            ProjectionLedgerStore::new(RealSys, path)
                .observe()
                .unwrap_err(),
            Error::UnknownTag
        );
    }

    #[test]
    fn missing_and_malformed_versions_are_distinct() {
        let dir = tempfile::tempdir().unwrap();
        let missing = write_ledger(dir.path(), r#"{"links":[]}"#);
        assert_eq!(
            ProjectionLedgerStore::new(RealSys, missing)
                .observe()
                .unwrap_err(),
            Error::MissingVersion
        );

        let malformed = write_ledger(dir.path(), r#"{"version":7}"#);
        assert_eq!(
            ProjectionLedgerStore::new(RealSys, malformed)
                .observe()
                .unwrap_err(),
            Error::MalformedVersion
        );
    }

    #[test]
    fn a_malformed_document_is_a_document_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_ledger(
            dir.path(),
            r#"{"version":"1.0.0","links":[{"dest":7}]}"#,
        );
        assert!(matches!(
            ProjectionLedgerStore::new(RealSys, path)
                .observe()
                .unwrap_err(),
            Error::MalformedDocument(_)
        ));
    }

    #[test]
    fn a_changed_document_changes_the_revision() {
        let dir = tempfile::tempdir().unwrap();
        let path =
            write_ledger(dir.path(), r#"{"version":"1.0.0","links":[]}"#);
        let first = ProjectionLedgerStore::new(RealSys, path.clone())
            .observe()
            .unwrap();
        std::fs::write(&path, r#"{"version":"1.0.0","links":[{"source_id":"s","dest":"d","target":"t","kind":"symlink","source_pin":"p"}]}"#).unwrap();
        let second =
            ProjectionLedgerStore::new(RealSys, path).observe().unwrap();
        assert_ne!(first.revision, second.revision);
        assert_eq!(first.version, second.version);
    }

    #[test]
    fn a_session_observes_under_the_ledger_guard() {
        let dir = tempfile::tempdir().unwrap();
        let path =
            write_ledger(dir.path(), r#"{"version":"1.0.0","links":[]}"#);
        let store = ProjectionLedgerStore::new(RealSys, path);
        let session = store.begin_migration().unwrap();
        assert!(matches!(
            session.observe().unwrap(),
            GuardedObservation::Ready(Stamp {
                version: CURRENT,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn a_session_and_a_normal_save_share_the_guard() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("links.json");
        crate::ledger::save(&RealSys, &path, &Ledger::default())
            .await
            .unwrap();

        let store = ProjectionLedgerStore::new(RealSys, path.clone());
        let session = store.begin_migration().unwrap();
        let guard_path = crate::ledger::guard_path_for(&path);
        assert!(
            omni_utils::lock::LockGuard::try_acquire_exclusive(&guard_path)
                .await
                .unwrap()
                .is_none(),
            "a normal save must wait for the migration session"
        );
        drop(session);
        assert!(
            omni_utils::lock::LockGuard::try_acquire_exclusive(&guard_path)
                .await
                .unwrap()
                .is_some(),
            "dropping the session releases the guard"
        );

        let guard = crate::ledger::begin_guard(&path).await.unwrap();
        let file =
            open_lock(&RealSys, &crate::ledger::guard_path_for(&path)).unwrap();
        assert!(
            MigrationGuard::try_acquire_exclusive(file)
                .unwrap()
                .is_none(),
            "a session must wait for a normal save"
        );
        drop(guard);
    }

    #[test]
    fn the_catalog_has_no_steps_and_names_the_chain() {
        let catalog = ProjectionLedgerCatalog::new();
        assert_eq!(catalog.id(), CATALOG);
        assert_eq!(catalog.binding().name, CHAIN);
        assert_eq!(catalog.binding(), ledger_chain().binding(CHAIN));
    }

    #[test]
    fn the_sidecar_path_and_bytes_match_the_writer() {
        let path = Path::new("/ws/.omni/sources/projection/links.json");
        assert_eq!(
            chain_path_for(path),
            Path::new("/ws/.omni/sources/projection/links.json.chain")
        );
        assert_eq!(
            crate::ledger::guard_path_for(path),
            Path::new("/ws/.omni/sources/projection/links.json.lock")
        );
        assert_eq!(chain_bytes(), b"projection-ledger\n");
    }

    #[test]
    fn a_current_observation_gates_as_up_to_date() {
        let dir = tempfile::tempdir().unwrap();
        let path =
            write_ledger(dir.path(), r#"{"version":"1.0.0","links":[]}"#);
        let stamp =
            ProjectionLedgerStore::new(RealSys, path).observe().unwrap();
        let check = omni_migration::gate_access(
            StoreState::Ready(stamp.version),
            CURRENT,
            |_| -> Result<(), Error> {
                panic!("the cold path must not run for a current store")
            },
        )
        .unwrap();
        assert!(matches!(check, omni_migration::Check::UpToDate));
    }
}
