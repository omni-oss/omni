//! RFC 0032 observation and a zero-step migration catalog for the generator
//! session at `<output>/.omni/generator.json`.
//!
//! The session keeps its current `1.0.0` document. This module only makes it
//! observable by the shared migration contract: it reads the document, maps the
//! version tag, computes a content revision, checks the additive chain sidecar,
//! and holds the session guard in a session. No transition is defined and no
//! document is rewritten.
//!
//! # Chain and sidecar
//!
//! The session belongs to the [`CHAIN`] chain. A normal save writes
//! `<session>.chain` beside the document ([`chain_bytes`]) after publishing the
//! document. Until that sidecar exists, an existing session is read as this
//! adapter's legacy chain for the observed version; observation itself writes
//! nothing. A session whose sidecar names a different chain is a
//! `ChainMismatch`, and a missing session file remains the documented default.
//!
//! # Guard and lock order
//!
//! Mutations take `<session>.lock` exclusively for the whole read-modify-write:
//! [`crate::GenSession::write_delta_or_prune`] acquires it before loading and
//! keeps it through the write or prune, [`crate::GenSession::write_to_disk`]
//! holds it for its write, and a migration session takes the same file in
//! [`begin_migration`](omni_migration::MigrationStore::begin_migration).
//!
//! The generator runs before this guard is taken. Never hold it while running
//! the generator, materializing remote sources, or waiting on a source-store or
//! advisory lock; take it only after the run completes, around the session
//! read-modify-write. Inside that path the file guard is acquired before the
//! in-memory session mutex, never the other way round. A future migration step
//! follows the same order: materialize and run first, release those locks, and
//! only then take this guard.

use std::path::{Path, PathBuf};

use omni_migration::{
    AuthorizedStep, BackendSupport, Catalog, CatalogId, Chain, ChainBinding,
    ChainName, Error, GuardedObservation, MigrationGuard, MigrationSession,
    MigrationStore, Revision, Stamp, Step, StepCapabilities, StepId,
    StepOutcome, StoreId, Version, open_lock,
};
use serde_json::Value;
use system_traits::{FsFileLock, FsRead, FsReadAsync};

use crate::gen_session::SessionFile;

/// The chain this store belongs to. It is written beside the session in a
/// `.chain` sidecar once the session is next saved.
pub const CHAIN: ChainName = ChainName::new("generator-session");

/// The catalog identity for the zero-step generator-session chain.
pub const CATALOG: CatalogId = CatalogId(0x0032_0006);

/// The only session version this build reads.
pub const CURRENT: Version = Version(1);

/// Suffix of the sidecar that records [`CHAIN`].
pub const CHAIN_SUFFIX: &str = ".chain";

/// Suffix of the guard file that serializes session mutations.
pub const LOCK_SUFFIX: &str = ".lock";

/// The chain sidecar path for `path`.
pub fn chain_path_for(path: &Path) -> PathBuf {
    sidecar_path(path, CHAIN_SUFFIX)
}

/// The guard path for `path`: `<session>.lock`.
pub fn guard_path_for(path: &Path) -> PathBuf {
    sidecar_path(path, LOCK_SUFFIX)
}

/// The bytes a normal save writes to the chain sidecar.
pub fn chain_bytes() -> &'static [u8] {
    b"generator-session\n"
}

/// A step type for the zero-step chain. No value exists today; a future
/// migration adds variants and a real catalog edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GeneratorSessionStep {}

impl StepId for GeneratorSessionStep {
    fn stable_id(&self) -> u32 {
        match *self {}
    }
}

/// The read-only catalog for the generator-session chain.
#[derive(Clone, Copy, Debug, Default)]
pub struct GeneratorSessionCatalog;

impl GeneratorSessionCatalog {
    pub fn new() -> Self {
        Self
    }

    fn binding(&self) -> ChainBinding {
        session_chain().binding(CHAIN)
    }

    fn backend(&self) -> BackendSupport {
        // The save stages in the session's directory and replaces the document,
        // but does not sync the parent directory. Every future step is therefore
        // refused until the backend grows a parent sync.
        BackendSupport {
            durable: false,
            atomic_publish: true,
        }
    }
}

fn session_chain() -> Chain<'static, GeneratorSessionStep> {
    Chain::new(CURRENT, &[])
        .expect("the static generator-session chain is valid")
}

impl Catalog<GeneratorSessionStep> for GeneratorSessionCatalog {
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
        _step: Step<GeneratorSessionStep>,
    ) -> Option<StepCapabilities> {
        None
    }
}

/// The generator session as a migration store.
pub struct GeneratorSessionStore<S> {
    sys: S,
    path: PathBuf,
}

impl<S> GeneratorSessionStore<S> {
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

impl<S: FsRead> GeneratorSessionStore<S> {
    /// Observe without taking the guard or writing anything. The session is one
    /// atomically replaced document, so a single read is coherent.
    pub fn observe(&self) -> Result<Stamp, Error> {
        read_stamp(&self.sys, &self.path)
    }
}

impl<S> Catalog<GeneratorSessionStep> for GeneratorSessionStore<S> {
    fn id(&self) -> CatalogId {
        CATALOG
    }

    fn binding(&self) -> ChainBinding {
        GeneratorSessionCatalog.binding()
    }

    fn backend(&self) -> BackendSupport {
        GeneratorSessionCatalog.backend()
    }

    fn capabilities(
        &self,
        _step: Step<GeneratorSessionStep>,
    ) -> Option<StepCapabilities> {
        None
    }
}

impl<S> MigrationStore<GeneratorSessionStep> for GeneratorSessionStore<S>
where
    S: omni_migration::MigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock,
{
    type Session<'a>
        = GeneratorSessionSession<'a, S>
    where
        Self: 'a;

    fn begin_migration(&self) -> Result<Self::Session<'_>, Error> {
        let file = open_lock(&self.sys, &guard_path_for(&self.path))?;
        let guard = MigrationGuard::acquire_exclusive(file)?;
        Ok(GeneratorSessionSession {
            store: self,
            _guard: guard,
        })
    }
}

/// A guarded generator-session session.
pub struct GeneratorSessionSession<'a, S>
where
    S: omni_migration::MigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock,
{
    store: &'a GeneratorSessionStore<S>,
    _guard: MigrationGuard<<S as system_traits::BaseFsOpen>::File>,
}

impl<S> Catalog<GeneratorSessionStep> for GeneratorSessionSession<'_, S>
where
    S: omni_migration::MigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock,
{
    fn id(&self) -> CatalogId {
        CATALOG
    }

    fn binding(&self) -> ChainBinding {
        GeneratorSessionCatalog.binding()
    }

    fn backend(&self) -> BackendSupport {
        GeneratorSessionCatalog.backend()
    }

    fn capabilities(
        &self,
        _step: Step<GeneratorSessionStep>,
    ) -> Option<StepCapabilities> {
        None
    }
}

impl<S> MigrationSession<GeneratorSessionStep>
    for GeneratorSessionSession<'_, S>
where
    S: omni_migration::MigrationSys,
    <S as system_traits::BaseFsOpen>::File: FsFileLock,
{
    fn observe(&self) -> Result<GuardedObservation, Error> {
        Ok(GuardedObservation::Ready(self.store.observe()?))
    }

    fn probe(&self) -> BackendSupport {
        GeneratorSessionCatalog.backend()
    }

    fn apply(
        &mut self,
        _step: AuthorizedStep<GeneratorSessionStep>,
    ) -> StepOutcome {
        // The production catalog has no edge. A runner cannot reach this
        // without a test-only catalog.
        StepOutcome::NotCommitted(Error::MissingStep)
    }
}

/// Read and validate a session into a migration stamp.
///
/// A missing session is `MissingVersion`: there is no record yet, and
/// observation must not create the file, its directory, the sidecar or a lock.
pub fn read_stamp(sys: &impl FsRead, path: &Path) -> Result<Stamp, Error> {
    check_chain(sys, path)?;
    let bytes = match sys.fs_read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::MissingVersion);
        }
        Err(error) => return Err(Error::from(error)),
    };
    let format = omni_file_data_serde::ext_to_format(
        path.extension().unwrap_or_default(),
    )
    .map_err(|error| Error::MalformedDocument(error.to_string()))?;
    let value: Value = omni_file_data_serde::from_slice(&bytes, format)
        .map_err(|error| Error::MalformedDocument(error.to_string()))?;
    let version = session_version(&value)?;
    let _: SessionFile = omni_file_data_serde::from_slice(&bytes, format)
        .map_err(|error| Error::MalformedDocument(error.to_string()))?;
    Ok(Stamp {
        store: store_id(path),
        chain: CHAIN,
        revision: Revision(revision(&bytes)),
        version,
    })
}

fn check_chain(sys: &impl FsRead, path: &Path) -> Result<(), Error> {
    match sys.fs_read(chain_path_for(path)) {
        Ok(bytes) => validate_chain_bytes(&bytes),
        // Existing sessions were written before the chain sidecar existed.
        // They are the legacy generator-session chain until the next normal
        // save records the sidecar.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::from(error)),
    }
}

/// Ordinary async loaders use the same read-only chain check as observation.
pub(crate) async fn check_chain_async(
    sys: &(impl FsReadAsync + Sync),
    path: &Path,
) -> Result<(), Error> {
    match sys.fs_read_async(chain_path_for(path)).await {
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

fn session_version(value: &Value) -> Result<Version, Error> {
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

    fn write_session(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("generator.json");
        std::fs::write(&path, body).unwrap();
        path
    }

    const CURRENT_BODY: &str =
        r#"{"version":"1.0.0","generators":{"gen":{"inputs":{"k":"v"}}}}"#;

    #[test]
    fn a_current_session_observes_as_version_one_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_session(dir.path(), CURRENT_BODY);
        let before = std::fs::read(&path).unwrap();
        let store = GeneratorSessionStore::new(RealSys, path.clone());

        let stamp = store.observe().unwrap();

        assert_eq!(stamp.version, CURRENT);
        assert_eq!(stamp.chain, CHAIN);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!chain_path_for(&path).exists());
        assert!(!guard_path_for(&path).exists());
    }

    #[test]
    fn a_missing_session_is_missing_version_and_creates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/generator.json");
        let store = GeneratorSessionStore::new(RealSys, path.clone());

        assert_eq!(store.observe().unwrap_err(), Error::MissingVersion);
        assert!(!dir.path().join("nested").exists(), "no directory created");
        assert!(!chain_path_for(&path).exists());
        assert!(!guard_path_for(&path).exists());
    }

    #[test]
    fn a_malformed_session_is_a_document_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_session(dir.path(), r#"{"version":"1.0.0"#);
        let before = std::fs::read(&path).unwrap();
        let store = GeneratorSessionStore::new(RealSys, path.clone());

        assert!(matches!(
            store.observe().unwrap_err(),
            Error::MalformedDocument(_)
        ));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!chain_path_for(&path).exists());
    }

    #[test]
    fn an_unknown_newer_version_is_unknown_not_malformed() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_session(dir.path(), r#"{"version":"2.0.0"}"#);
        let before = std::fs::read(&path).unwrap();
        let store = GeneratorSessionStore::new(RealSys, path.clone());

        assert_eq!(store.observe().unwrap_err(), Error::UnknownTag);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert!(!chain_path_for(&path).exists());
    }

    #[test]
    fn missing_and_malformed_versions_are_distinct() {
        let dir = tempfile::tempdir().unwrap();
        let missing = write_session(dir.path(), r#"{"generators":{}}"#);
        assert_eq!(
            GeneratorSessionStore::new(RealSys, missing)
                .observe()
                .unwrap_err(),
            Error::MissingVersion
        );

        let malformed =
            write_session(dir.path(), r#"{"version":7,"generators":{}}"#);
        assert_eq!(
            GeneratorSessionStore::new(RealSys, malformed)
                .observe()
                .unwrap_err(),
            Error::MalformedVersion
        );
    }

    #[test]
    fn a_changed_session_changes_the_revision() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_session(dir.path(), CURRENT_BODY);
        let first = GeneratorSessionStore::new(RealSys, path.clone())
            .observe()
            .unwrap();
        std::fs::write(
            &path,
            r#"{"version":"1.0.0","generators":{"gen":{"inputs":{"k":"v2"}}}}"#,
        )
        .unwrap();
        let second =
            GeneratorSessionStore::new(RealSys, path).observe().unwrap();
        assert_ne!(first.revision, second.revision);
    }

    #[test]
    fn a_session_observes_under_its_guard_and_blocks_a_second_guard() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_session(dir.path(), CURRENT_BODY);
        let store = GeneratorSessionStore::new(RealSys, path.clone());
        let session = store.begin_migration().unwrap();
        assert!(matches!(
            session.observe().unwrap(),
            GuardedObservation::Ready(Stamp {
                version: CURRENT,
                ..
            })
        ));
        assert!(guard_path_for(&path).exists());

        let file = open_lock(&RealSys, &guard_path_for(&path)).unwrap();
        assert!(
            MigrationGuard::try_acquire_exclusive(file)
                .unwrap()
                .is_none(),
            "the session holds the same guard a normal save takes"
        );
    }

    #[test]
    fn a_foreign_chain_sidecar_is_a_mismatch_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_session(dir.path(), CURRENT_BODY);
        let before = std::fs::read(&path).unwrap();
        std::fs::write(chain_path_for(&path), b"source-pins\n").unwrap();

        assert_eq!(
            GeneratorSessionStore::new(RealSys, path.clone())
                .observe()
                .unwrap_err(),
            Error::ChainMismatch
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(
            std::fs::read(chain_path_for(&path)).unwrap(),
            b"source-pins\n"
        );
        assert!(!guard_path_for(&path).exists());
    }

    #[test]
    fn a_legacy_session_without_a_sidecar_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_session(dir.path(), CURRENT_BODY);
        assert_eq!(
            GeneratorSessionStore::new(RealSys, path.clone())
                .observe()
                .unwrap()
                .chain,
            CHAIN
        );
        assert!(!chain_path_for(&path).exists());
    }

    #[test]
    fn the_sidecar_paths_and_bytes_match_the_writer() {
        let path = Path::new("/repo/.omni/generator.json");
        assert_eq!(
            chain_path_for(path),
            Path::new("/repo/.omni/generator.json.chain")
        );
        assert_eq!(
            guard_path_for(path),
            Path::new("/repo/.omni/generator.json.lock")
        );
        assert_eq!(chain_bytes(), b"generator-session\n");
    }

    #[test]
    fn the_catalog_has_no_steps() {
        let catalog = GeneratorSessionCatalog::new();
        assert_eq!(catalog.id(), CATALOG);
        assert_eq!(catalog.binding().name, CHAIN);
        assert_eq!(
            catalog.backend(),
            BackendSupport {
                durable: false,
                atomic_publish: true,
            }
        );
    }

    #[test]
    fn a_current_observation_gates_as_up_to_date() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_session(dir.path(), CURRENT_BODY);
        let stamp =
            GeneratorSessionStore::new(RealSys, path).observe().unwrap();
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
